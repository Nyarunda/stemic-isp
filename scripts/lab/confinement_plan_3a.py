"""Offline confinement contract. A valid plan is not kernel proof.

The step order is a review schema, NOT a safe executable bootstrap order.
Namespace setup would need to precede the final capability and syscall
restrictions. No function here applies any step or admits a process.
"""
from dataclasses import dataclass

from trace_writer_3a import TraceWriter

EXECUTION_READY = False
STEP_NAMES = (
    "no_new_privs", "drop_capabilities", "resource_limits",
    "seccomp_default_kill", "private_pid_namespace", "private_procfs",
    "close_inherited_fds",
)
FORBIDDEN = frozenset({
    "ptrace", "mount", "un" + "share", "setns", "pivot_root", "chroot",
    "kexec_load", "bpf", "perf_event_open", "process_vm_writev",
    "process_vm_readv",
})
# Deliberately narrow illustrative profile, not a tested tracer ABI.
# No attachment, descriptor reopening, duplication or process creation.
ALLOWED = frozenset({
    "read", "write", "close", "exit", "exit_group", "fstat",
    "clock_gettime", "rt_sigreturn", "getpid", "gettid",
})
LIMITS = (
    ("NOFILE", 64), ("NPROC", 3), ("CORE", 0),
    ("CPU", 10), ("AS", 256 * 1024 * 1024),
)
KEYS = {
    "no_new_privs": {"enabled"},
    "drop_capabilities": {"target"},
    "resource_limits": {name for name, _ in LIMITS},
    "seccomp_default_kill": {"default", "allow"},
    "private_pid_namespace": {"required"},
    "private_procfs": {"required", "pid_namespace_only"},
    "close_inherited_fds": {"keep"},
}


@dataclass(frozen=True)
class Step:
    name: str
    params: tuple


@dataclass(frozen=True)
class Plan:
    writer: TraceWriter
    steps: tuple


def build_plan(writer):
    if type(writer) is not TraceWriter:
        raise ValueError("invalid_writer")
    plan = Plan(writer, (
        Step("no_new_privs", (("enabled", True),)),
        Step("drop_capabilities", (("target", frozenset()),)),
        Step("resource_limits", LIMITS),
        Step("seccomp_default_kill", (("default", "kill"), ("allow", ALLOWED))),
        Step("private_pid_namespace", (("required", True),)),
        Step("private_procfs", (("required", True), ("pid_namespace_only", True))),
        Step("close_inherited_fds", (("keep", frozenset({0, 1, 2, writer.fd})),)),
    ))
    if validate_plan(plan):
        raise ValueError("invalid_default_plan")
    return plan


def validate_plan(plan):
    """Return fixed findings; empty means structural validity only."""
    if (type(plan) is not Plan or type(plan.writer) is not TraceWriter
            or type(plan.steps) is not tuple):
        return ("invalid_plan",)
    findings = set()
    if plan.writer.fd <= 2:
        findings.add("invalid_writer_fd")
    if any(type(s) is not Step or type(s.name) is not str for s in plan.steps):
        return ("invalid_step",)
    names = tuple(s.name for s in plan.steps)
    if names != STEP_NAMES:
        findings.add("step_order_or_membership")
    if len(names) != len(set(names)):
        findings.add("duplicate_step")
    for step in plan.steps:
        if step.name not in KEYS:
            findings.add("unknown_step")
            continue
        if (type(step.params) is not tuple
                or any(type(p) is not tuple or len(p) != 2
                       or type(p[0]) is not str for p in step.params)):
            findings.add("invalid_parameters")
            continue
        params = dict(step.params)
        if len(params) != len(step.params) or set(params) != KEYS[step.name]:
            findings.add("parameter_keys")
            continue
        if step.name in ("no_new_privs", "private_pid_namespace", "private_procfs"):
            if any(v is not True for v in params.values()):
                findings.add("required_control_disabled")
        elif step.name == "drop_capabilities":
            if type(params["target"]) is not frozenset or params["target"]:
                findings.add("capabilities_not_empty")
        elif step.name == "resource_limits":
            if any(type(v) is not int or v < 0 for v in params.values()):
                findings.add("invalid_limit")
            else:
                if params["CORE"] != 0:
                    findings.add("core_limit_nonzero")
                if any(not 0 < params[k] <= maximum for k, maximum in LIMITS
                       if k != "CORE"):
                    findings.add("limit_out_of_range")
                if params["NOFILE"] <= max(2, plan.writer.fd):
                    findings.add("writer_exceeds_nofile")
        elif step.name == "seccomp_default_kill":
            if params["default"] != "kill":
                findings.add("seccomp_default_not_kill")
            allow = params["allow"]
            if type(allow) is not frozenset or not allow or any(type(n) is not str for n in allow):
                findings.add("invalid_syscall_allowlist")
            else:
                if allow & FORBIDDEN:
                    findings.add("forbidden_syscall")
                if allow != ALLOWED:
                    findings.add("syscall_profile_changed")
        elif step.name == "close_inherited_fds":
            keep = params["keep"]
            if (type(keep) is not frozenset or any(type(n) is not int for n in keep)
                    or keep != frozenset({0, 1, 2, plan.writer.fd})):
                findings.add("invalid_keep_set")
    return tuple(sorted(findings))
