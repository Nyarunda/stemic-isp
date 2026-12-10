import inspect
import unittest
from dataclasses import replace

import confinement_plan_3a as model
from trace_writer_3a import TraceWriter


class ConfinementPlanTests(unittest.TestCase):
    def setUp(self):
        self.writer = TraceWriter("tracer", 3, (1, 20),
                                  frozenset({("tracer", 3)}))
        self.plan = model.build_plan(self.writer)

    def changed(self, name, **changes):
        steps = []
        for step in self.plan.steps:
            if step.name == name:
                params = dict(step.params)
                params.update(changes)
                step = replace(step, params=tuple(params.items()))
            steps.append(step)
        return replace(self.plan, steps=tuple(steps))

    def test_default(self):
        self.assertEqual(model.validate_plan(self.plan), ())
        self.assertFalse(model.EXECUTION_READY)

    def test_every_missing_step(self):
        for i, name in enumerate(model.STEP_NAMES):
            with self.subTest(name=name):
                steps = self.plan.steps[:i] + self.plan.steps[i+1:]
                self.assertIn("step_order_or_membership",
                              model.validate_plan(replace(self.plan, steps=steps)))

    def test_duplicate(self):
        steps = self.plan.steps + (self.plan.steps[0],)
        self.assertIn("duplicate_step", model.validate_plan(replace(self.plan, steps=steps)))

    def test_reorder(self):
        steps = tuple(reversed(self.plan.steps))
        self.assertIn("step_order_or_membership",
                      model.validate_plan(replace(self.plan, steps=steps)))

    def test_unknown_key(self):
        self.assertIn("parameter_keys", model.validate_plan(
            self.changed("no_new_privs", unexpected=True)))

    def test_default_action(self):
        self.assertIn("seccomp_default_not_kill", model.validate_plan(
            self.changed("seccomp_default_kill", default="allow")))

    def test_capabilities(self):
        self.assertIn("capabilities_not_empty", model.validate_plan(
            self.changed("drop_capabilities", target=frozenset({"CAP_SYS_ADMIN"}))))

    def test_core(self):
        self.assertIn("core_limit_nonzero", model.validate_plan(
            self.changed("resource_limits", CORE=1)))

    def test_bad_limits(self):
        for key, value in (("CPU", 0), ("AS", -1), ("NOFILE", True), ("NPROC", 4)):
            with self.subTest(key=key):
                self.assertTrue(model.validate_plan(self.changed("resource_limits", **{key: value})))

    def test_keep_set(self):
        for keep in (frozenset({0, 1, 2, 3, 4}), frozenset({0, 1, 2}),
                     frozenset({False, 1, 2, 3})):
            with self.subTest(keep=keep):
                self.assertIn("invalid_keep_set", model.validate_plan(
                    self.changed("close_inherited_fds", keep=keep)))

    def test_each_forbidden_syscall(self):
        for name in ("ptrace", "mount", "unshare", "setns", "pivot_root", "chroot",
                     "kexec_load", "bpf", "perf_event_open", "process_vm_writev",
                     "process_vm_readv"):
            with self.subTest(name=name):
                self.assertIn("forbidden_syscall", model.validate_plan(
                    self.changed("seccomp_default_kill", allow=model.ALLOWED | {name})))

    def test_unknown_syscall(self):
        self.assertIn("syscall_profile_changed", model.validate_plan(
            self.changed("seccomp_default_kill", allow=model.ALLOWED | {"dup"})))

    def test_required_controls(self):
        for name, key in (("no_new_privs", "enabled"), ("private_pid_namespace", "required"),
                          ("private_procfs", "required"), ("private_procfs", "pid_namespace_only")):
            with self.subTest(name=name, key=key):
                self.assertIn("required_control_disabled", model.validate_plan(
                    self.changed(name, **{key: False})))

    def test_source_has_no_execution_calls(self):
        source = inspect.getsource(model)
        for name in ("prctl", "setrlimit", "unshare", "os.", "subprocess"):
            self.assertNotIn(name, source)
        self.assertFalse(model.EXECUTION_READY)
