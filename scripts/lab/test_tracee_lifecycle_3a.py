import unittest
from tracee_lifecycle_3a import LEGAL, LifecycleError, State, TraceeLifecycle


IDENTITY = (123, 456)
PATHS = {
    State.SPAWNED: (),
    State.BOUND: (State.BOUND,),
    State.RUNNING: (State.BOUND, State.RUNNING),
    State.SIGNALLED: (State.BOUND, State.RUNNING, State.SIGNALLED),
    State.WAITED: (State.BOUND, State.RUNNING, State.WAITED),
    State.REAPED: (State.BOUND, State.RUNNING, State.WAITED, State.REAPED),
}


def at(state):
    model = TraceeLifecycle(IDENTITY)
    if state is State.CLOSED:
        model = at(State.REAPED)
        model.close(IDENTITY, certain=True)
    elif state is State.UNCONTAINED:
        model.transition(State.UNCONTAINED)
    else:
        for step in PATHS[state]:
            model.transition(step, observed=IDENTITY)
    return model


class LifecycleTests(unittest.TestCase):
    def test_every_illegal_transition(self):
        expected = {
            State.SPAWNED: {State.BOUND, State.UNCONTAINED},
            State.BOUND: {State.RUNNING, State.SIGNALLED, State.UNCONTAINED},
            State.RUNNING: {State.SIGNALLED, State.WAITED, State.UNCONTAINED},
            State.SIGNALLED: {State.WAITED, State.UNCONTAINED},
            State.WAITED: {State.REAPED, State.UNCONTAINED},
            State.REAPED: {State.CLOSED, State.UNCONTAINED},
            State.CLOSED: set(),
            State.UNCONTAINED: set(),
        }
        self.assertEqual(LEGAL, expected)
        for source in State:
            for target in State:
                if target not in expected[source]:
                    with self.subTest(source=source, target=target):
                        model = at(source)
                        with self.assertRaisesRegex(LifecycleError, "illegal_lifecycle_transition"):
                            model.transition(target)
                        self.assertIs(model.state, source)

    def test_signalled_path(self):
        model = at(State.SIGNALLED)
        model.transition(State.WAITED, observed=IDENTITY)
        model.transition(State.REAPED, observed=IDENTITY)
        model.close(IDENTITY, certain=True)
        self.assertIs(model.state, State.CLOSED)

    def test_substitution_at_every_identity_transition(self):
        for source, target in ((State.SPAWNED, State.BOUND),
                               (State.BOUND, State.RUNNING),
                               (State.RUNNING, State.SIGNALLED),
                               (State.SIGNALLED, State.WAITED),
                               (State.WAITED, State.REAPED)):
            with self.subTest(target=target):
                model = at(source)
                with self.assertRaisesRegex(LifecycleError, "tracee_identity_mismatch"):
                    model.transition(target, observed=(999, 456))
                self.assertIs(model.state, State.UNCONTAINED)

    def test_reused_pid(self):
        model = at(State.WAITED)
        with self.assertRaisesRegex(LifecycleError, "tracee_identity_mismatch"):
            model.transition(State.REAPED, observed=(123, 457))
        self.assertIs(model.state, State.UNCONTAINED)

    def test_identity_before_close(self):
        model = at(State.REAPED)
        with self.assertRaisesRegex(LifecycleError, "tracee_identity_mismatch"):
            model.close((123, 457), certain=True)
        self.assertIs(model.state, State.UNCONTAINED)
        self.assertFalse(model.close_attempted)
        with self.assertRaises(LifecycleError):
            model.close(IDENTITY, certain=True)

    def test_double_close(self):
        model = at(State.CLOSED)
        with self.assertRaisesRegex(LifecycleError, "close_already_attempted"):
            model.close(IDENTITY, certain=True)
        self.assertIs(model.state, State.CLOSED)

    def test_uncertain_close_no_retry(self):
        model = at(State.REAPED)
        with self.assertRaisesRegex(LifecycleError, "close_outcome_uncertain"):
            model.close(IDENTITY, certain=False)
        self.assertTrue(model.close_attempted)
        self.assertIs(model.state, State.UNCONTAINED)
        with self.assertRaisesRegex(LifecycleError, "close_already_attempted"):
            model.close(IDENTITY, certain=True)

    def test_close_cannot_be_bypassed(self):
        model = at(State.REAPED)
        with self.assertRaisesRegex(LifecycleError, "close_requires_explicit_outcome"):
            model.transition(State.CLOSED, observed=IDENTITY)
        self.assertIs(model.state, State.REAPED)

    def test_terminal_states(self):
        for terminal in (State.CLOSED, State.UNCONTAINED):
            model = at(terminal)
            for target in State:
                with self.assertRaises(LifecycleError):
                    model.transition(target, observed=IDENTITY)
            with self.assertRaises(LifecycleError):
                model.close(IDENTITY, certain=True)
            self.assertIs(model.state, terminal)
