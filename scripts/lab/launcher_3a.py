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
import probe_evidence_3a as evidence
import probe_udp_3a as probe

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
EXT_TASKS = ("evidence-down", "evidence-up", "probe-send", "probe-receive")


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


def extended_plan(a, task, case=None, phase=None, nonce=None):
    require(task in EXT_TASKS, "unknown_extended_task")
    if task.startswith("evidence-"):
        require(case is phase is nonce is None, "unexpected_task_arguments")
        require(a.get("evidence_readback_authorized") is True
                and a.get("ipv6_fixture_authorized") is True, "evidence_role_not_approved")
        return ("readback", CAP_NET_ADMIN, "resource.net",
                a["resource_net_ns"], (PYTHON, "-E", "-s", "-B",
                str(INSTALL / "probe_evidence_3a.py"), task.split("-", 1)[1]))
    require(a.get("probe_role_reviewed") is True
            and a.get("probe_topology_reviewed") is True, "probe_role_not_approved")
    probe.payload(case, phase, nonce, 1)
    _, sender, receiver, _ = probe.endpoint_pair(a, case, phase)
    action = task.split("-", 1)[1]
    endpoint = sender if action == "send" else receiver
    role = a["probe_endpoints"][endpoint]
    return (endpoint, None, probe.ENDPOINT_PINS[endpoint], role["namespace"],
            (PYTHON, "-E", "-s", "-B", str(INSTALL / "probe_udp_3a.py"),
             case, phase, nonce, action))


def all_roles(a):
    roles = dict(a["roles"])
    if "probe_identities" in a:
        probe.validate_identities(a)
        roles.update(a["probe_identities"])
        roles.update(probe.acquisition_identities(a))
    else:
        require(not probe.acquisition_identities(a), "acquisition_requires_probe_mapping")
    return roles


def validate_mapping(a):
    lab.validate_approval(a, "enforcer")
    require(a.get("peer_pins_reviewed") is True
            and a.get("local_install_reviewed") is True
            and a.get("launcher_reviewed") is True, "launcher_review_missing")
    roles = all_roles(a)
    for field in ("host_gid", "host_uid", "uid", "gid"):
        values = [r[field] for r in roles.values()]
        require(all(lab.integer(x) and 0 < x < 2**32 - 1 for x in values)
                and len(set(values)) == len(roles), "invalid_role_mapping")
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


# Complete reviewed installation registry; bootstrap and active
# approval use the same module/key pairs. No automatic digest refresh.
INSTALL_MODULES = (
    ("provision_3a.py", "provisioner_sha256"),
    ("launcher_3a.py", "launcher_sha256"),
    ("closed_only_3a.py", "worker_sha256"),
    ("ipv6_linklocal_3a.py", "ipv6_fixture_sha256"),
    ("probe_udp_3a.py", "probe_sha256"),
    ("probe_evidence_3a.py", "evidence_sha256"),
    ("fixture_network_3a.py", "fixture_network_sha256"),
    ("contain_3a.py", "supervisor_sha256"),
    ("fault_lifecycle_3a.py", "fault_lifecycle_sha256"),
    ("witness_3a.py", "witness_sha256"),
    ("readback_stream_3a.py", "readback_stream_sha256"),
    ("external_containment_3a.py", "external_containment_sha256"),
    ("runtime_owner_3a.py", "runtime_owner_sha256"),
    ("owned_process_3a.py", "owned_process_sha256"),
    ("evidence_retention_3a.py", "evidence_retention_sha256"),
    ("systemd_lifecycle_3a.py", "systemd_lifecycle_sha256"),
    ("network_readback_3a.py", "network_readback_sha256"),
    ("inventory_collector_3a.py", "inventory_collector_sha256"),
    ("witness_acquisition_3a.py", "witness_acquisition_sha256"),
    ("inventory_stream_3a.py", "inventory_stream_sha256"),
    ("offload_preflight_3a.py", "offload_preflight_sha256"),
    ("owned_witness_3a.py", "owned_witness_sha256"),
    ("confined_trace_3a.py", "confined_trace_sha256"),
)


UNIT_FILES = (
    ("stemic-3a-fixture.service", "fixture_unit_sha256"),
    ("stemic-3a-stop-guard.service", "stop_guard_unit_sha256"),
    ("stemic-3a-close-only.service", "close_only_unit_sha256"),
    ("stemic-3a-owner.service", "owner_unit_sha256"),
)


def review_unit_digest_fields(blobs):
    require(isinstance(blobs, dict)
            and set(blobs) == {name for name, _ in UNIT_FILES},
            "incomplete_reviewed_unit_set")
    require(all(type(data) is bytes and data for data in blobs.values()),
            "invalid_reviewed_unit_bytes")
    return {key: hashlib.sha256(blobs[name]).hexdigest()
            for name, key in UNIT_FILES}


def validate_unit_digests(a):
    for _, key in UNIT_FILES:
        digest = a.get(key)
        require(isinstance(digest, str) and len(digest) == 64
                and all(c in "0123456789abcdef" for c in digest),
                "invalid_unit_digest")


def verify_unit_files(a):
    validate_unit_digests(a)
    directory = Path("/etc/systemd/system")
    verified_directory(directory)
    for name, key in UNIT_FILES:
        path = directory / name
        info = path.lstat()
        require(lab.root_owned(info, stat.S_ISREG) and info.st_nlink == 1,
                "unsafe_unit_file")
        require(hashlib.sha256(path.read_bytes()).hexdigest() == a[key],
                "unit_digest_mismatch")


def review_digest_fields(blobs):
    """Pure digest producer for the exact reviewed runtime source set."""
    require(isinstance(blobs, dict)
            and set(blobs) == {name for name, _ in INSTALL_MODULES},
            "incomplete_reviewed_module_set")
    require(all(type(data) is bytes and data for data in blobs.values()),
            "invalid_reviewed_module_bytes")
    return {key: hashlib.sha256(blobs[name]).hexdigest()
            for name, key in INSTALL_MODULES}


def validate_install_digests(a):
    for _, key in INSTALL_MODULES:
        digest = a.get(key)
        require(isinstance(digest, str) and len(digest) == 64
                and all(c in "0123456789abcdef" for c in digest),
                "invalid_install_digest")


def verify_install(a):
    validate_install_digests(a)
    verified_directory(INSTALL)
    for name, key in INSTALL_MODULES:
        path = INSTALL / name
        info = path.lstat()
        require(lab.root_owned(info, stat.S_ISREG) and info.st_nlink == 1,
                "unsafe_install_file")
        require(hashlib.sha256(path.read_bytes()).hexdigest() == a[key],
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


def enter_network(a, lib, pin, identity):
    require(pin in set(probe.ENDPOINT_PINS.values()) and identity != a["host_net_ns"],
            "unexpected_network_target")
    verified_directory(PINS)
    userfd = open_pin("resource.user", a["resource_user_ns"])
    try:
        netfd = open_pin(pin, identity)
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
    require(lab.identity(os.stat("/proc/self/ns/user")) == a["resource_user_ns"]
            and lab.identity(os.stat("/proc/self/ns/net")) == identity,
            "entered_namespace_mismatch")
    for key in ("uid", "gid"):
        expected = [(0, 0)] + [(r[key], r["host_" + key]) for r in all_roles(a).values()]
        require(mapping_matches(Path("/proc/self/" + key + "_map").read_text(),
                                expected), "namespace_id_mapping_mismatch")


def enter_resource(a, lib):
    enter_network(a, lib, "resource.net", a["resource_net_ns"])
    lab.check_namespace(a)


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
    r = all_roles(a)[role]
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


def probe_sandbox_spec():
    """Default-deny candidate, only fixed datagram socket types.

    Exact syscall needs are unmeasured on the approved installation.
    Never relax this policy automatically if a dry run fails.
    """
    # CPython startup/read-only imports, procfs inspection, bounded
    # timeouts, memory, and stdio. No process or namespace creation.
    names = ("read", "write", "readv", "writev", "close", "fstat",
             "newfstatat", "statx", "lseek", "pread64", "getdents64",
             "readlink", "readlinkat", "access", "faccessat", "faccessat2",
             "getcwd", "mmap", "mprotect", "munmap", "mremap", "brk",
             "madvise", "arch_prctl", "set_tid_address", "set_robust_list",
             "rseq", "futex", "rt_sigaction", "rt_sigprocmask", "rt_sigreturn",
             "sigaltstack", "getpid", "gettid", "getppid", "getuid", "geteuid",
             "getgid", "getegid", "getresuid", "getresgid", "getgroups",
             "uname", "getrandom", "prlimit64", "getrlimit", "clock_gettime",
             "clock_nanosleep", "nanosleep", "poll", "ppoll", "select",
             "pselect6", "sched_getaffinity", "exit", "exit_group",
             "execve", "bind", "sendto", "recvfrom", "getsockname",
             "getpeername", "getsockopt", "setsockopt", "fcntl")
    rules = [(name, ()) for name in names]
    # openat read-only. O_TMPFILE includes O_DIRECTORY; exclude the latter
    # so read-only directory opens remain possible.
    writes = (os.O_ACCMODE | os.O_CREAT | os.O_TRUNC | os.O_APPEND
              | (getattr(os, "O_TMPFILE", 0) & ~os.O_DIRECTORY))
    rules.append(("openat", ((2, 7, writes, 0),)))
    for request in (lab.NS_GET_USERNS, 0x8933, 0x5421, 0x541b, 0x5401):
        rules.append(("ioctl", ((1, 4, request, 0),)))
    # SCMP_CMP_EQ = 4. Enumerate socket flags instead of accepting an
    # unconstrained type/protocol. No raw, packet, TCP, Unix or netlink.
    for family in (socket.AF_INET, socket.AF_INET6):
        for flags in (0, socket.SOCK_CLOEXEC, socket.SOCK_NONBLOCK,
                      socket.SOCK_CLOEXEC | socket.SOCK_NONBLOCK):
            for protocol in (0, socket.IPPROTO_UDP):
                rules.append(("socket", ((0, 4, family, 0),
                                         (1, 4, socket.SOCK_DGRAM | flags, 0),
                                         (2, 4, protocol, 0))))
    return rules


def actuator_sandbox_spec():
    """Candidate in-process close/readback filter, never an exec profile.

    Only route-netlink sockets. Seccomp cannot inspect netlink payloads;
    trusted fixed close-only code and the child netns are essential.
    """
    excluded = {"socket", "execve", "bind", "sendto", "recvfrom",
                "getsockname", "getpeername", "getsockopt", "setsockopt", "ioctl"}
    rules = [(name, cmps) for name, cmps in probe_sandbox_spec()
             if name not in excluded]
    for name in ("bind", "sendto", "recvmsg", "getsockname", "getsockopt", "setsockopt"):
        rules.append((name, ()))
    for flags in (0, socket.SOCK_CLOEXEC, socket.SOCK_NONBLOCK,
                  socket.SOCK_CLOEXEC | socket.SOCK_NONBLOCK):
        rules.append(("socket", ((0, 4, socket.AF_NETLINK, 0),
                                 (1, 4, socket.SOCK_RAW | flags, 0),
                                 (2, 4, 0, 0))))
    return rules


def inventory_sandbox_spec():
    """Trusted fixed read-only tool runner, zero caps, scoped namespace.

    Seccomp cannot enforce exec paths or netlink message contents.
    No packet/raw IP socket, ptrace, namespace switch or privilege gain.
    Process creation is limited to ordinary subprocess implementation
    forms; exact ABI and tool compatibility must be tested.
    """
    rules = [(name, cmps) for name, cmps in actuator_sandbox_spec()
             if name != "socket"]
    for name in ("execve", "pipe2", "dup2", "dup3", "wait4", "vfork",
                 "fork", "recvfrom", "sendmsg", "close_range"):
        rules.append((name, ()))
    # Only ordinary child-process flags; no new namespace or thread.
    for flags in (17, 0x4111):
        rules.append(("clone", ((0, 4, flags, 0),)))
    for request in (0x8946, 0x8933, 0x541b, 0x5401):
        rules.append(("ioctl", ((1, 4, request, 0),)))
    for kind in (socket.SOCK_RAW, socket.SOCK_DGRAM):
        for flags in (0, socket.SOCK_CLOEXEC, socket.SOCK_NONBLOCK,
                      socket.SOCK_CLOEXEC | socket.SOCK_NONBLOCK):
            for protocol in (0, 16):
                rules.append(("socket", ((0, 4, socket.AF_NETLINK, 0),
                                         (1, 4, kind | flags, 0),
                                         (2, 4, protocol, 0))))
    # Legacy ethtool may require an ordinary datagram ioctl socket.
    rules.append(("socket", ((0, 4, socket.AF_INET, 0),
                             (1, 4, socket.SOCK_DGRAM | socket.SOCK_CLOEXEC, 0),
                             (2, 4, 0, 0))))
    return rules


def capture_sandbox_spec(packet_fd, reference_fd):
    """Receive-only in-process candidate, with two exact retained FDs.

    The packet descriptor is not intrinsically receive-only; enforce
    that property via the syscall profile. No socket creation, exec,
    process creation, descriptor duplication, transfer or transmission.
    """
    require(all(lab.integer(fd) and fd > 2 for fd in (packet_fd, reference_fd))
            and packet_fd != reference_fd, "invalid_capture_fds")
    excluded = {"socket", "execve", "write", "writev", "bind", "sendto",
                "recvfrom", "getsockname", "getpeername", "getsockopt",
                "setsockopt", "ioctl", "fcntl"}
    rules = [(name, cmps) for name, cmps in probe_sandbox_spec()
             if name not in excluded]
    # Only ordinary diagnostic/output pipes, never the packet socket.
    for fd in (1, 2):
        for name in ("write", "writev"):
            rules.append((name, ((0, 4, fd, 0),)))
    for name in ("recvmsg", "getsockname"):
        rules.append((name, ((0, 4, packet_fd, 0),)))
    for fd, level, option in (
            (packet_fd, socket.SOL_SOCKET, socket.SO_TYPE),
            (packet_fd, socket.SOL_SOCKET, 71),
            (packet_fd, 263, 6),
            (reference_fd, socket.SOL_SOCKET, 71)):
        rules.append(("getsockopt", ((0, 4, fd, 0), (1, 4, level, 0),
                                    (2, 4, option, 0))))
    rules.append(("ioctl", ((0, 4, reference_fd, 0), (1, 4, 0x8933, 0))))
    return rules


def install_sandbox(profile="worker", *, capture_fds=None):
    require(profile in ("worker", "probe", "actuator", "inventory", "capture"), "unknown_sandbox_profile")
    require((profile == "capture") == (capture_fds is not None), "capture_fd_profile_mismatch")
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
    # Keep the existing worker deny-list unchanged. Probe uses default deny.
    ctx = sec.seccomp_init(0x7FFF0000 if profile == "worker" else 0x00050000 | errno.EPERM)
    require(bool(ctx), "seccomp_init_failed")
    try:
        rules = [(name, 0x00050000 | error, cmps) for name, error, cmps in sandbox_spec()] if profile == "worker" else [(name, 0x7FFF0000, cmps) for name, cmps in
                 (probe_sandbox_spec() if profile == "probe" else
                  inventory_sandbox_spec() if profile == "inventory" else
                  capture_sandbox_spec(*capture_fds) if profile == "capture" else actuator_sandbox_spec())]
        if profile == "inventory":
            rules.append(("clone3", 0x00050000 | errno.ENOSYS, ()))
        for name, action, comparisons in rules:
            number = sec.seccomp_syscall_resolve_name(name.encode("ascii"))
            require(number >= 0, "unknown_seccomp_syscall")
            array = (ArgCmp * len(comparisons))(
                *(ArgCmp(*comparison) for comparison in comparisons))
            checked(sec.seccomp_rule_add_array(
                ctx, action, number, len(array), array),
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


def launch_extended(task, case=None, phase=None, nonce=None):
    require(EXECUTION_READY and lab.EXECUTION_READY and ipv6.EXECUTION_READY
            and evidence.EXECUTION_READY and probe.EXECUTION_READY,
            "preparation_only_execution_blocked")
    verified_directory(INSTALL)
    require(Path(__file__).resolve() == INSTALL / "launcher_3a.py",
            "wrong_launcher_location")
    a = lab.read_approval()
    validate_mapping(a)
    check_initial_context(a)
    role, cap, pin, identity, argv = extended_plan(a, task, case, phase, nonce)
    lib = libc()
    enter_network(a, lib, pin, identity)
    os.chdir("/")
    drop_identity(a, role, cap, lib)
    close_extra_descriptors()
    if task.startswith("probe-"):
        install_sandbox("probe")
        probe.check_context(a, role)
    else:
        install_sandbox()
        verify_role(a, role, cap)
    os.execve(PYTHON, argv, {"PATH": "/usr/sbin:/usr/bin", "LC_ALL": "C"})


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
    parser.add_argument("task", choices=TASKS + EXT_TASKS)
    parser.add_argument("--case", choices=evidence.CASE_IDS)
    parser.add_argument("--phase", choices=probe.PHASES)
    parser.add_argument("--nonce")
    args = parser.parse_args()
    try:
        if args.task in EXT_TASKS:
            launch_extended(args.task, args.case, args.phase, args.nonce)
        else:
            require(args.case is args.phase is args.nonce is None, "unexpected_task_arguments")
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
