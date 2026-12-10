import ast
import inspect
import unittest
from unittest.mock import Mock

import watchdog_3a as watchdog
from watchdog_3a import Watchdog, WatchdogError


class WatchdogTests(unittest.TestCase):
    def setUp(self):
        self.now = 100
        self.identity = (123, 456)
        self.recheck = Mock(return_value=True)
        self.kill = Mock(return_value=True)
        self.model = Watchdog(10, lambda: self.now, identity=self.identity,
                              recheck=self.recheck, kill=self.kill)

    def test_before_deadline(self):
        self.now = 109
        self.assertEqual(self.model.tick(), "ok")
        self.assertEqual(self.model.deadline_ns, 110)
        self.recheck.assert_not_called()
        self.kill.assert_not_called()

    def test_at_deadline(self):
        order = Mock()
        order.attach_mock(self.recheck, "recheck")
        order.attach_mock(self.kill, "kill")
        self.now = 110
        self.assertEqual(self.model.tick(), "expired")
        self.assertEqual(self.model.result, "killed")
        from unittest.mock import call
        self.assertEqual(order.mock_calls,
                         [call.recheck(self.identity), call.kill(self.identity)])

    def test_after_deadline_no_retry(self):
        self.now = 120
        self.assertEqual(self.model.tick(), "expired")
        self.now = 150
        self.assertEqual(self.model.tick(), "already_fired")
        self.kill.assert_called_once_with(self.identity)
        self.recheck.assert_called_once_with(self.identity)

    def test_identity_mismatch(self):
        self.recheck.return_value = False
        self.now = 110
        self.assertEqual(self.model.tick(), "expired")
        self.assertEqual(self.model.result, "identity_mismatch")
        self.assertEqual(self.model.tick(), "already_fired")
        self.kill.assert_not_called()

    def test_recheck_exception(self):
        self.recheck.side_effect = OSError("uncertain")
        self.now = 110
        self.assertEqual(self.model.tick(), "expired")
        self.assertEqual(self.model.result, "identity_mismatch")
        self.kill.assert_not_called()

    def test_kill_exception_no_retry(self):
        self.kill.side_effect = OSError("uncertain")
        self.now = 110
        self.assertEqual(self.model.tick(), "expired")
        self.assertEqual(self.model.result, "kill_failed")
        self.assertEqual(self.model.tick(), "already_fired")
        self.kill.assert_called_once_with(self.identity)

    def test_kill_false(self):
        self.kill.return_value = False
        self.now = 110
        self.assertEqual(self.model.tick(), "expired")
        self.assertEqual(self.model.result, "kill_failed")

    def test_backwards_clock(self):
        self.now = 105
        self.assertEqual(self.model.tick(), "ok")
        self.now = 104
        with self.assertRaisesRegex(WatchdogError, "clock_went_backwards"):
            self.model.tick()
        self.kill.assert_not_called()

    def test_invalid_deadline(self):
        for value in (-1, True, 1.5, "10"):
            with self.subTest(value=value):
                with self.assertRaisesRegex(WatchdogError, "invalid_deadline"):
                    Watchdog(value, lambda: self.now, identity=self.identity,
                             recheck=self.recheck, kill=self.kill)

    def test_stalled_supervisor(self):
        stalled = Mock()
        stalled.poll_once.side_effect = AssertionError("must not poll")
        self.now = 110
        self.assertEqual(self.model.tick(), "expired")
        self.assertEqual(self.model.result, "killed")
        self.kill.assert_called_once_with(self.identity)
        stalled.poll_once.assert_not_called()

    def test_reentrant_callback_no_retry(self):
        self.recheck.side_effect = lambda identity: (
            self.model.tick() == "already_fired")
        self.now = 110
        self.assertEqual(self.model.tick(), "expired")
        self.kill.assert_called_once_with(self.identity)

    def test_no_runtime_imports_or_polling(self):
        source = inspect.getsource(watchdog)
        tree = ast.parse(source)
        self.assertFalse(any(isinstance(n, (ast.Import, ast.ImportFrom))
                             for n in ast.walk(tree)))
        self.assertNotIn("poll_once", source)
        self.assertFalse(watchdog.EXECUTION_READY)
