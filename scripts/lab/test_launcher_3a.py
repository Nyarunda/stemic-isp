"""Offline launcher policy tests. No namespaces, privilege changes or VM access."""
import copy
import errno
import socket
import unittest
from unittest.mock import patch

import closed_only_3a as lab
import launcher_3a as launcher
from test_closed_only_3a import approval


def manifest():
    a = approval()
    a.update(peer_pins_reviewed=True, local_install_reviewed=True,
             launcher_sha256="c" * 64, ipv6_fixture_sha256="d" * 64)
    for role in a["roles"].values():
        role["host_gid"] = role["host_uid"] + 10000
    return a


class LauncherPolicyTests(unittest.TestCase):
    def test_all_tasks_fixed_and_privileges_separated(self):
        self.assertIsNone(launcher.plan("configure"))
        for task in launcher.TASKS[1:]:
            role, cap, argv = launcher.plan(task)
            self.assertEqual(cap, None if role == "observer" else 12)
            self.assertEqual(argv[:4], (launcher.PYTHON, "-E", "-s", "-B"))
            self.assertEqual(len(argv), 6)
            if task.startswith("ipv6-"):
                self.assertEqual(role, "readback")
                self.assertEqual(argv[-1], task.split("-", 1)[1])
            else:
                self.assertEqual(role, task)
                self.assertEqual(argv[-1], task)
        for task in ("shell", "reopen", "restart", "eth0", "readback --extra"):
            with self.assertRaises(lab.Blocked):
                launcher.plan(task)

    def test_exact_singleton_uid_and_gid_mapping(self):
        expected = [(0, 0), (100, 10100), (101, 10101), (102, 10102)]
        text = "0 0 1\n100 10100 1\n101 10101 1\n102 10102 1\n"
        self.assertTrue(launcher.mapping_matches(text, expected))
        for bad in (text + "200 10200 1\n", text.replace("100 10100 1", "100 10100 2"),
                    text.replace("101 10101 1", "101 0 1"),
                    text.replace("102 10102 1\n", "")):
            self.assertFalse(launcher.mapping_matches(bad, expected))

    def test_mapping_and_install_approval(self):
        a = manifest()
        launcher.validate_mapping(a)
        for key in ("peer_pins_reviewed", "local_install_reviewed", "launcher_reviewed"):
            invalid = copy.deepcopy(a)
            invalid[key] = False
            with self.assertRaises(lab.Blocked):
                launcher.validate_mapping(invalid)
        invalid = copy.deepcopy(a)
        invalid["roles"]["observer"]["host_gid"] = invalid["roles"]["readback"]["host_gid"]
        with self.assertRaises(lab.Blocked):
            launcher.validate_mapping(invalid)
        invalid = copy.deepcopy(a)
        invalid["launcher_sha256"] = "x" * 64
        with self.assertRaises(lab.Blocked):
            launcher.validate_mapping(invalid)

    def test_ipv6_configuration_policy_only_pinned_resource_links(self):
        self.assertEqual(launcher.VETH, ("sl3a_left", "sl3a_right"))
        self.assertEqual(dict(launcher.IPV6_VALUES), dict.fromkeys(
            ("accept_ra", "autoconf", "accept_redirects", "router_solicitations",
             "addr_gen_mode", "disable_ipv6"), 0))
        self.assertEqual(launcher.IPV6_VALUES[-1], ("disable_ipv6", 0))

    def test_seccomp_candidate_denies_namespace_escape_and_external_sockets(self):
        rules = launcher.sandbox_spec()
        for name in ("setns", "unshare", "mount", "capset", "setresuid",
                     "socketpair", "bpf", "io_uring_setup"):
            self.assertIn((name, errno.EPERM, ()), rules)
        self.assertIn(("clone3", errno.ENOSYS, ()), rules)
        self.assertIn(("socket", errno.EPERM, ((0, 1, socket.AF_NETLINK, 0),)), rules)
        for flag in launcher.NAMESPACE_FLAGS:
            self.assertIn(("clone", errno.EPERM, ((0, 7, flag, flag),)), rules)

    def test_all_tasks_block_before_read_or_os_action(self):
        for task in launcher.TASKS:
            with patch.object(lab, "read_approval") as read, \
                    patch.object(launcher, "verified_directory") as install, \
                    patch.object(launcher, "enter_resource") as enter, \
                    patch.object(launcher, "configure_ipv6") as configure, \
                    patch.object(launcher.os, "execve") as execute, \
                    self.assertRaisesRegex(lab.Blocked, "preparation_only_execution_blocked"):
                launcher.launch(task)
            for mocked in (read, install, enter, configure, execute):
                mocked.assert_not_called()


if __name__ == "__main__":
    unittest.main()
