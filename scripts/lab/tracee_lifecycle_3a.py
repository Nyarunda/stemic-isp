"""Offline tracee lifecycle model; no process, signal or descriptor syscalls."""
from enum import Enum

EXECUTION_READY = False


class LifecycleError(ValueError):
    """Fixed-code lifecycle failure."""


class State(str, Enum):
    SPAWNED = "spawned"
    BOUND = "bound"
    RUNNING = "running"
    SIGNALLED = "signalled"
    WAITED = "waited"
    REAPED = "reaped"
    CLOSED = "closed"
    UNCONTAINED = "uncontained"


LEGAL = {
    State.SPAWNED: frozenset({State.BOUND, State.UNCONTAINED}),
    State.BOUND: frozenset({State.RUNNING, State.SIGNALLED, State.UNCONTAINED}),
    State.RUNNING: frozenset({State.SIGNALLED, State.WAITED, State.UNCONTAINED}),
    State.SIGNALLED: frozenset({State.WAITED, State.UNCONTAINED}),
    State.WAITED: frozenset({State.REAPED, State.UNCONTAINED}),
    State.REAPED: frozenset({State.CLOSED, State.UNCONTAINED}),
    State.CLOSED: frozenset(),
    State.UNCONTAINED: frozenset(),
}


def valid_identity(identity):
    return (type(identity) is tuple and len(identity) == 2
            and all(type(n) is int and n > 0 for n in identity))


class TraceeLifecycle:
    """Pure transition ledger, not an attestation of process identity.

    The caller supplies observed identity and close outcome as plain data.
    A real owner must independently obtain these from trusted kernel handles.
    """
    def __init__(self, spawned_identity):
        if not valid_identity(spawned_identity):
            raise LifecycleError("invalid_spawn_identity")
        self._state = State.SPAWNED
        self._spawned_identity = spawned_identity
        self._identity = None
        self._close_attempted = False

    @property
    def state(self):
        return self._state

    @property
    def identity(self):
        return self._identity

    @property
    def close_attempted(self):
        return self._close_attempted

    def _check_move(self, target):
        if type(target) is not State or target not in LEGAL[self._state]:
            raise LifecycleError("illegal_lifecycle_transition")

    def _check_identity(self, observed, expected):
        if not valid_identity(observed) or observed != expected:
            self._state = State.UNCONTAINED
            raise LifecycleError("tracee_identity_mismatch")

    def transition(self, target, *, observed=None):
        self._check_move(target)
        if target is State.CLOSED:
            raise LifecycleError("close_requires_explicit_outcome")
        if target is State.BOUND:
            self._check_identity(observed, self._spawned_identity)
            self._identity = observed
        elif target in (State.RUNNING, State.SIGNALLED, State.WAITED, State.REAPED):
            self._check_identity(observed, self._identity)
        elif observed is not None:
            raise LifecycleError("unexpected_identity")
        self._state = target

    def close(self, observed, *, certain):
        """Record one attempted close; never perform a real close syscall."""
        if self._close_attempted:
            raise LifecycleError("close_already_attempted")
        self._check_move(State.CLOSED)
        self._check_identity(observed, self._identity)
        if type(certain) is not bool:
            raise LifecycleError("invalid_close_outcome")
        self._close_attempted = True
        if not certain:
            self._state = State.UNCONTAINED
            raise LifecycleError("close_outcome_uncertain")
        self._state = State.CLOSED
