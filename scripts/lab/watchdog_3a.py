"""Offline watchdog deadline model; no process creation or OS operations.

A caller supplies a clock and identity-bound callbacks. This model does
not establish that the callbacks are kernel-backed, independent, or
capable of containment when the actual runtime owner stalls.
"""
EXECUTION_READY = False


class WatchdogError(ValueError):
    """Fixed-code watchdog failure."""


class Watchdog:
    def __init__(self, deadline_ns, clock, *, identity, recheck, kill):
        if type(deadline_ns) is not int or deadline_ns < 0:
            raise WatchdogError("invalid_deadline")
        if (type(identity) is not tuple or len(identity) != 2
                or any(type(n) is not int or n <= 0 for n in identity)):
            raise WatchdogError("invalid_identity")
        if not all(callable(fn) for fn in (clock, recheck, kill)):
            raise WatchdogError("invalid_watchdog_callback")
        self._clock = clock
        self._identity = identity
        self._recheck = recheck
        self._kill = kill
        self._last = self._read_clock()
        self._deadline = self._last + deadline_ns
        self._fired = False
        self._result = None

    @property
    def deadline_ns(self):
        return self._deadline

    @property
    def result(self):
        return self._result

    def _read_clock(self):
        now = self._clock()
        if type(now) is not int or now < 0:
            raise WatchdogError("invalid_clock")
        return now

    def tick(self):
        if self._fired:
            return "already_fired"
        now = self._read_clock()
        if now < self._last:
            raise WatchdogError("clock_went_backwards")
        self._last = now
        if now < self._deadline:
            return "ok"

        # Latch before invoking either callback, including reentrant calls.
        # Failed or uncertain outcomes must never cause a retry.
        self._fired = True
        self._result = "identity_mismatch"
        try:
            verified = self._recheck(self._identity) is True
        except Exception:
            verified = False
        if verified:
            self._result = "kill_failed"
            try:
                if self._kill(self._identity) is True:
                    self._result = "killed"
            except Exception:
                pass
        return "expired"
