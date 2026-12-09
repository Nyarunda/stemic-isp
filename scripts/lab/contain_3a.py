"""Independent close-only 3A supervisor candidate. Preparation only.

No grant, link-up, firewall write, generic command or automatic restart.
Never run against the lab VM or in CI until separately authorized.
"""
import ctypes as C
import errno
import fcntl
import hashlib
import json
import os
from pathlib import Path
import select
import signal
import socket
import struct
import stat
import subprocess
import sys
import time

import closed_only_3a as lab
import ipv6_linklocal_3a as ipv6
import launcher_3a as launcher
import provision_3a as provision

EXECUTION_READY = False
PINS = launcher.PINS
INSTALL = launcher.INSTALL
LOCK = "containment.lock"
LATCH = "containment-latched.json"
WATCH_ROLES = ("enforcer", "observer")
# These are review targets, not measured detection or closure guarantees.
POLL_MS = 250
STARTUP_MS = 10000
HEARTBEAT_MS = 8000
TERM_WAIT_MS = 2000
MAX_EVENT_BYTES = 4096
MAX_EVENTS_PER_READ = 32
RTM_NEWLINK = 16
RTM_GETLINK = 18
IFF_UP = 1
NLMSG_ERROR = 2
IFLA_IFNAME = 3
IFLA_LINK = 5
IFLA_LINKINFO = 18
IFLA_LINK_NETNSID = 37
IFLA_INFO_KIND = 1


def require(condition, reason):
    lab.require(condition, reason)


def peer_specs(a):
    """Derive only the two approved peer targets; never accept a caller target."""
    require(a.get("format_version") == 1, "unknown_manifest_format")
    require(set(a["links"]) == lab.LINKS
            and set(a["peers"]) == {pair[0] for pair in provision.PAIRS},
            "incomplete_peer_manifest")
    require(provision.exact_id(a["resource_user_ns"])
            and provision.exact_id(a["resource_net_ns"])
            and provision.exact_id(a["host_net_ns"])
            and provision.exact_id(a["host_user_ns"]), "invalid_namespace_identity")
    require(a["resource_user_ns"] != a["host_user_ns"], "host_user_namespace_refused")
    seen = {tuple(a["host_net_ns"]), tuple(a["resource_net_ns"])}
    require(len(seen) == 2, "host_namespace_refused")
    result = []
    for local, remote, pin in provision.PAIRS:
        p = a["peers"][local]
        link = a["links"][local]
        require(p["pin"] == pin and p["ifname"] == remote
                and provision.exact_id(p["namespace"]), "wrong_peer_manifest")
        require(tuple(p["namespace"]) not in seen, "overlapping_network_namespaces")
        seen.add(tuple(p["namespace"]))
        require(all(lab.integer(x) and 0 < x <= 0x7fffffff for x in
                    (p["ifindex"], p["resource_ifindex"], link["ifindex"],
                     link["peer_ifindex"])), "invalid_peer_index")
        require(p["ifindex"] == link["peer_ifindex"]
                and p["resource_ifindex"] == link["ifindex"]
                and lab.integer(p["resource_netnsid"])
                and lab.integer(link["peer_netnsid"]), "peer_manifest_mismatch")
        result.append({"pin": pin, "namespace": p["namespace"], "name": remote,
                       "index": p["ifindex"], "other_index": p["resource_ifindex"],
                       "other_nsid": p["resource_netnsid"]})
    require(a["links"]["sl3a_left"]["ifindex"] != a["links"]["sl3a_right"]["ifindex"],
            "duplicate_resource_index")
    return result


def attrs(data):
    result = {}
    pos = 0
    while pos < len(data):
        require(pos + 4 <= len(data), "truncated_link_attribute")
        length, kind = struct.unpack_from("=HH", data, pos)
        require(length >= 4 and pos + length <= len(data), "invalid_link_attribute")
        key = kind & 0x3fff
        require(key not in result, "duplicate_link_attribute")
        result[key] = data[pos + 4:pos + length]
        pos += (length + 3) & ~3
    require(pos == len(data), "invalid_link_alignment")
    return result


def int_attr(value):
    require(len(value) == 4, "invalid_link_integer")
    return struct.unpack("=i", value)[0]


def verify_link_reply(data, seq, spec):
    require(len(data) >= 32, "short_link_reply")
    length, kind, flags, sequence, _ = struct.unpack_from("=IHHII", data)
    require(length == len(data) and kind == RTM_NEWLINK and sequence == seq
            and not flags & 0x12, "unexpected_link_reply")
    _, _, _, index, link_flags, _ = struct.unpack_from("=BBHiII", data, 16)
    values = attrs(data[32:])
    require(index == spec["index"]
            and values.get(IFLA_IFNAME) == spec["name"].encode() + b"\0"
            and int_attr(values.get(IFLA_LINK, b"")) == spec["other_index"]
            and int_attr(values.get(IFLA_LINK_NETNSID, b"")) == spec["other_nsid"],
            "peer_link_identity_changed")
    info = attrs(values.get(IFLA_LINKINFO, b""))
    require(info.get(IFLA_INFO_KIND) == b"veth\0", "peer_not_veth")
    return not bool(link_flags & IFF_UP)


def link_request(seq, index, close=False):
    """For writes change only IFF_UP to zero, addressed by pinned ifindex."""
    require(lab.integer(index) and 0 < index <= 0x7fffffff, "invalid_peer_index")
    kind = RTM_NEWLINK if close else RTM_GETLINK
    flags = 5 if close else 1  # NLM_F_REQUEST | NLM_F_ACK for write
    return (struct.pack("=IHHII", 32, kind, flags, seq, 0)
            + struct.pack("=BBHiII", 0, 0, 0, index, 0, IFF_UP if close else 0))


def verify_ack(data, seq, index):
    require(len(data) >= 36, "short_close_ack")
    length, kind, flags, sequence, _ = struct.unpack_from("=IHHII", data)
    require(length == len(data) and kind == NLMSG_ERROR and sequence == seq
            and not flags & 0x12 and struct.unpack_from("=i", data, 16)[0] == 0,
            "close_ack_uncertain")
    # The embedded request header must match the exact fixed close request.
    require(data[20:36] == link_request(seq, index, True)[:16], "wrong_close_ack")


def netlink_exchange(sock, request):
    sock.sendto(request, (0, 0))
    data, _, flags, sender = sock.recvmsg(65536)
    require(sender == (0, 0) and flags == 0, "uncertain_netlink_sender")
    return data


def verify_peer_pin(a, spec, fd):
    require(lab.identity(os.fstat(fd)) == spec["namespace"], "peer_pin_changed")
    owner = fcntl.ioctl(fd, lab.NS_GET_USERNS)
    try:
        require(lab.identity(os.fstat(owner)) == a["resource_user_ns"],
                "wrong_peer_namespace_owner")
    finally:
        os.close(owner)


def restrict_peer_child(a, spec, lib, close):
    """Trusted child-root only; no host authority, exec or inherited FDs.

    The separate readback child has zero capabilities. Root in the
    child user namespace remains a trusted role, not hostile code.
    """
    require(lab.identity(os.stat("/proc/self/ns/user")) == a["resource_user_ns"]
            and lab.identity(os.stat("/proc/self/ns/net")) == spec["namespace"]
            and a["resource_user_ns"] != a["host_user_ns"],
            "peer_entry_identity_changed")
    cap = launcher.CAP_NET_ADMIN if close else None
    last_cap = int(Path("/proc/sys/kernel/cap_last_cap").read_text())
    require(launcher.CAP_NET_ADMIN <= last_cap <= 63, "unexpected_capability_range")
    os.setgroups([])
    for index in range(last_cap + 1):
        if index != cap:
            launcher.prctl(lib, launcher.PR_CAPBSET_DROP, index)
    launcher.prctl(lib, launcher.PR_CAP_AMBIENT, launcher.PR_CAP_AMBIENT_CLEAR_ALL)
    launcher.set_caps(lib, cap)
    launcher.prctl(lib, launcher.PR_SET_NO_NEW_PRIVS, 1)
    launcher.close_extra_descriptors()
    launcher.install_sandbox("actuator")
    status = dict(line.split(":", 1) for line in Path("/proc/self/status").read_text()
                  .splitlines() if ":" in line)
    mask = 0 if cap is None else lab.NET_ADMIN
    require(all(int(status[k].strip(), 16) == mask
                for k in ("CapInh", "CapPrm", "CapEff", "CapBnd"))
            and int(status["CapAmb"].strip(), 16) == 0
            and status["NoNewPrivs"].strip() == "1"
            and status["Seccomp"].strip() == "2"
            and os.getresuid() == (0, 0, 0) and os.getresgid() == (0, 0, 0)
            and not os.getgroups(), "peer_actuator_privilege_mismatch")
    require(lab.identity(os.stat("/proc/self/ns/user")) == a["resource_user_ns"]
            and lab.identity(os.stat("/proc/self/ns/net")) == spec["namespace"],
            "peer_namespace_changed")
    for name in os.listdir("/proc/self/fd"):
        number = int(name)
        try:
            info = os.fstat(number)
        except OSError as exc:
            # The directory listing itself can contain a now-closed FD.
            require(number > 2 and exc.errno == errno.EBADF, "descriptor_check_failed")
            continue
        require(number <= 2 and (stat.S_ISFIFO(info.st_mode) or stat.S_ISREG(info.st_mode)
                or (stat.S_ISCHR(info.st_mode)
                    and info.st_rdev == os.stat("/dev/null").st_rdev)),
                "unexpected_actuator_descriptor")


def close_peer_child(a, spec, fd, close):
    """Short-lived scoped actuator, enters only its already pinned peer."""
    verify_peer_pin(a, spec, fd)
    lib = launcher.libc()
    # Enter the child user namespace first: no initial-namespace
    # capability is retained by the actuator. The inherited verified
    # target FD is checked again by the fixed launcher entry path.
    launcher.enter_network(a, lib, spec["pin"], spec["namespace"])
    restrict_peer_child(a, spec, lib, close)
    with socket.socket(socket.AF_NETLINK, socket.SOCK_RAW, 0) as sock:
        sock.bind((0, 0))
        sock.settimeout(2)
        # Do not mutate an interface that cannot be identified.
        already_down = verify_link_reply(
            netlink_exchange(sock, link_request(1, spec["index"])), 1, spec)
        if close and not already_down:
            verify_ack(netlink_exchange(sock, link_request(2, spec["index"], True)),
                       2, spec["index"])
    # Independent second socket/readback; ACK alone never counts.
    with socket.socket(socket.AF_NETLINK, socket.SOCK_RAW, 0) as reader:
        reader.bind((0, 0))
        reader.settimeout(2)
        require(verify_link_reply(
            netlink_exchange(reader, link_request(3, spec["index"])), 3, spec),
            "peer_still_up")
    require(lab.identity(os.stat("/proc/self/ns/net")) == spec["namespace"],
            "peer_readback_identity_changed")


def child_operation(a, spec, fd, close):
    """Bounded direct child; never signal an arbitrary supplied PID."""
    pid = os.fork()
    if pid == 0:
        try:
            close_peer_child(a, spec, fd, close)
            os._exit(0)
        except BaseException:
            os._exit(1)
    try:
        pidfd = os.pidfd_open(pid)
    except OSError:
        # Only the unreaped direct child; never a caller-supplied PID.
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        deadline = time.monotonic() + 2
        while time.monotonic() < deadline:
            if os.waitpid(pid, os.WNOHANG)[0] == pid:
                break
            time.sleep(0.05)
        return False
    try:
        if not select.select([pidfd], [], [], 8)[0]:
            signal.pidfd_send_signal(pidfd, signal.SIGKILL)
            if select.select([pidfd], [], [], 2)[0]:
                os.waitpid(pid, 0)
            return False
        _, status = os.waitpid(pid, 0)
        return os.WIFEXITED(status) and os.WEXITSTATUS(status) == 0
    finally:
        os.close(pidfd)


def decision(now, started, last, dead, fault):
    """Pure close-only decision. No healthy event can clear a fault latch."""
    require(lab.integer(now) and lab.integer(started) and now >= started,
            "invalid_supervisor_clock")
    if fault:
        return "reported_or_latched_fault"
    if dead:
        return "watched_process_exit"
    if any(role not in last for role in WATCH_ROLES):
        if now - started >= STARTUP_MS:
            return "startup_timeout"
    for role, stamp in last.items():
        require(role in WATCH_ROLES and lab.integer(stamp) and started <= stamp <= now,
                "invalid_heartbeat_clock")
        if now - stamp >= HEARTBEAT_MS:
            return "heartbeat_timeout"
    return None


def accept_event(role, data, last, now_ns, started_ns):
    """Fixed role-specific event protocol; process pipe is local provenance."""
    require(role in WATCH_ROLES and 0 < len(data) <= MAX_EVENT_BYTES,
            "invalid_worker_event")
    event = lab.parse_json(data)
    require(isinstance(event, dict)
            and event.get("owner_self_review") is True
            and set(event) <= {"event", "monotonic_ns", "owner_self_review", "reason"},
            "invalid_worker_event")
    stamp = event.get("monotonic_ns")
    require(lab.integer(stamp) and started_ns <= stamp <= now_ns
            and now_ns - stamp < HEARTBEAT_MS * 1000000
            and (role not in last or stamp > last[role]), "stale_worker_event")
    kind = event.get("event")
    if kind == "containment_required":
        return True
    allowed = {
        "enforcer": {"install_ack_not_proof", "enforcer_heartbeat_not_proof"},
        "observer": {"observer_ready_not_traffic_proof", "observer_heartbeat_not_proof"},
    }
    require(kind in allowed[role] and "reason" not in event, "unexpected_worker_event")
    last[role] = stamp
    return False


def record_latch(reason):
    # Exclusive boot-local latch; /run is not persistent across reboot.
    fd = os.open(PINS / LATCH, os.O_WRONLY | os.O_CREAT | os.O_EXCL
                 | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
    with os.fdopen(fd, "w") as out:
        json.dump({"event": "containment_latched", "reason": reason,
                   "owner_self_review": True}, out)
        out.write("\n")
        out.flush()
        os.fsync(out.fileno())
    directory = os.open(PINS, os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    try:
        os.fsync(directory)
    finally:
        os.close(directory)


def close_all(a, pins, reason):
    """Attempt both independently even if one fails; no reopening or retry."""
    try:
        record_latch(reason)
        durable = True
    except Exception:
        # A failed latch (including an unexpected ordinary exception)
        # cannot prevent either close attempt. Report uncertainty below.
        durable = False
    outcomes = []
    for spec, fd in pins:
        try:
            # Rebind the resource identity to the peer namespace ID.
            require(provision.query_peer_nsid(spec["pin"], "resource.net", {
                spec["pin"]: spec["namespace"], "resource.net": a["resource_net_ns"],
            }) == spec["other_nsid"], "peer_nsid_changed")
            try:
                closed = child_operation(a, spec, fd, True)
            except Exception:
                closed = False
            # Even if the close outcome is unknown, a separate readback
            # may establish state. It never upgrades an uncertain ACK.
            observed = child_operation(a, spec, fd, False)
            outcomes.append(closed and observed)
        except Exception:
            # Isolate every ordinary failure to this peer. No guessed
            # target or retry; continue to the other independently.
            outcomes.append(False)
    verified = len(outcomes) == 2 and all(outcomes)
    lab.emit("peer_links_down_readback_not_traffic_proof" if verified else
             "isolation_unverified_console_required", latch_recorded=durable,
             peers_verified=sum(outcomes))
    return durable and verified


def stop_processes(processes):
    """Close first, then terminate/reap exact children; no restart."""
    for proc, fd in processes.values():
        try:
            signal.pidfd_send_signal(fd, signal.SIGKILL)
        except ProcessLookupError:
            pass
    ok = True
    for proc, fd in processes.values():
        try:
            proc.wait(timeout=TERM_WAIT_MS / 1000)
        except subprocess.TimeoutExpired:
            ok = False
        finally:
            os.close(fd)
            proc.stdout.close()
    return ok


def watch(processes, started_ns, stopping):
    poll = select.poll()
    sources = {}
    buffers = {}
    for role, (proc, pidfd) in processes.items():
        pipe = proc.stdout.fileno()
        os.set_blocking(pipe, False)
        poll.register(pipe, select.POLLIN | select.POLLHUP | select.POLLERR)
        poll.register(pidfd, select.POLLIN)
        sources[pipe] = (role, False)
        sources[pidfd] = (role, True)
        buffers[role] = b""
    last = {}
    while True:
        if stopping[0]:
            return "operator_stop_requested"
        for fd, flags in poll.poll(POLL_MS):
            role, is_pid = sources[fd]
            if is_pid or flags & (select.POLLHUP | select.POLLERR | select.POLLNVAL):
                return "worker_exit_or_pipe_loss"
            data = os.read(fd, MAX_EVENT_BYTES)
            require(bool(data), "worker_pipe_closed")
            buffers[role] += data
            lines = buffers[role].split(b"\n")
            buffers[role] = lines.pop()
            require(len(buffers[role]) <= MAX_EVENT_BYTES
                    and len(lines) <= MAX_EVENTS_PER_READ, "worker_event_overflow")
            for line in lines:
                if accept_event(role, line, last, time.monotonic_ns(), started_ns):
                    return "worker_containment_demand"
        now = time.monotonic_ns() // 1000000
        fault = decision(now, started_ns // 1000000,
                         {r: s // 1000000 for r, s in last.items()}, False, False)
        if fault:
            return fault
        # Separate supervisor liveness, not firewall/readback evidence.
        # Future external owner authenticates this exact process pipe.
        lab.emit("supervisor_heartbeat_not_proof")


def context(a):
    launcher.validate_mapping(a)
    # The launcher's location check is specific to its own script. Validate
    # supervisor directly, using the provisioner's fixed host/boot requirements.
    require(os.getresuid() == (0, 0, 0) and os.getresgid() == (0, 0, 0),
            "operator_root_required")
    require(not os.environ.get("CI") and not os.environ.get("GITHUB_ACTIONS"),
            "ci_execution_refused")
    require(os.uname().release == lab.KERNEL, "kernel_mismatch")
    release = Path("/etc/os-release").read_text().splitlines()
    require('VERSION_ID="24.04"' in release and "ID=ubuntu" in release, "os_mismatch")
    require(Path("/etc/machine-id").read_text().strip() == a["machine_id"]
            and Path("/proc/sys/kernel/random/boot_id").read_text().strip() == a["boot_id"],
            "host_or_boot_mismatch")
    provision.host_context(a)
    for kind in ("user", "net"):
        require(lab.identity(os.stat("/proc/1/ns/" + kind)) == a["host_" + kind + "_ns"],
                "wrong_host_pid1_namespace")
    launcher.verify_install(a)
    require(Path(__file__).resolve() == INSTALL / "contain_3a.py",
            "wrong_supervisor_location")
    info = Path(__file__).lstat()
    require(lab.root_owned(info, stat.S_ISREG) and info.st_nlink == 1
            and hashlib.sha256(Path(__file__).read_bytes()).hexdigest()
            == a["supervisor_sha256"], "supervisor_digest_mismatch")


def supervise():
    require(EXECUTION_READY and lab.EXECUTION_READY and ipv6.EXECUTION_READY
            and launcher.EXECUTION_READY and provision.EXECUTION_READY,
            "preparation_only_execution_blocked")
    a = lab.read_approval()
    context(a)
    specs = peer_specs(a)
    launcher.verified_directory(PINS)
    lock = os.open(PINS / LOCK, os.O_WRONLY | os.O_CREAT | os.O_EXCL
                   | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
    pins = []
    processes = {}
    reason = "supervisor_stop_or_uncertain"
    stopping = [False]

    def request_stop(_signum, _frame):
        stopping[0] = True

    signal.signal(signal.SIGTERM, request_stop)
    signal.signal(signal.SIGINT, request_stop)
    try:
        require(not os.path.lexists(PINS / LATCH), "existing_containment_latch")
        all_pins_verified = True
        for spec in specs:
            fd = None
            try:
                fd = launcher.open_pin(spec["pin"], spec["namespace"])
                verify_peer_pin(a, spec, fd)
                pins.append((spec, fd))
                fd = None
            except Exception:
                all_pins_verified = False
            finally:
                if fd is not None:
                    try:
                        os.close(fd)
                    except OSError:
                        all_pins_verified = False
        require(all_pins_verified, "isolation_unverified_console_required")
        # A later reviewed orchestration must prove reciprocal FD identity,
        # closed initial state and supervisor lifecycle before any link-up.
        # Never launch workers on an already-up or substituted fixture.
        for spec, fd in pins:
            require(provision.query_peer_nsid(spec["pin"], "resource.net", {
                spec["pin"]: spec["namespace"], "resource.net": a["resource_net_ns"],
            }) == spec["other_nsid"], "peer_nsid_changed")
            require(child_operation(a, spec, fd, False), "initial_peer_down_unverified")
        require(not stopping[0], "operator_stop_requested")
        started = time.monotonic_ns()
        for role in WATCH_ROLES:
            proc = subprocess.Popen(
                [launcher.PYTHON, "-E", "-s", "-B",
                 str(INSTALL / "launcher_3a.py"), role],
                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL, close_fds=True, cwd="/",
                env={"PATH": "/usr/sbin:/usr/bin", "LC_ALL": "C"})
            try:
                processes[role] = (proc, os.pidfd_open(proc.pid))
            except OSError:
                proc.kill()
                proc.wait(timeout=TERM_WAIT_MS / 1000)
                proc.stdout.close()
                raise
        reason = watch(processes, started, stopping)
    finally:
        try:
            contained = close_all(a, pins, reason)
        finally:
            drained = stop_processes(processes)
            for _, fd in pins:
                os.close(fd)
            os.close(lock)
        lab.emit("direct_workers_reaped_not_descendant_drain_proof" if drained else
                 "worker_drain_unverified_console_required")
        require(contained and drained, "containment_or_drain_unverified")


def main():
    try:
        supervise()
    except lab.Blocked as exc:
        lab.emit("containment_required", reason=str(exc))
        return 1
    except (OSError, ValueError, KeyError, TypeError, AttributeError,
            subprocess.SubprocessError, OverflowError, struct.error):
        lab.emit("containment_required", reason="supervisor_unverified_or_uncertain")
        return 1
    return 1  # a stopped supervisor is never an active or healthy status


if __name__ == "__main__":
    sys.exit(main())
