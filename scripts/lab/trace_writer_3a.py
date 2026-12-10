"""Offline descriptor ownership audit; no live admission or FD transfer."""
from dataclasses import dataclass

EXECUTION_READY = False


@dataclass(frozen=True)
class Descriptor:
    holder: str
    fd: int
    identity: tuple
    writable: bool
    cloexec: bool


@dataclass(frozen=True)
class TraceWriter:
    """Logical ownership only; an injected inventory is not kernel proof."""
    owner: str
    fd: int
    identity: tuple
    allowed: frozenset

    def __post_init__(self):
        if (type(self.owner) is not str or not self.owner
                or type(self.fd) is not int or self.fd < 0
                or type(self.identity) is not tuple or len(self.identity) != 2
                or any(type(n) is not int or n < 0 for n in self.identity)
                or type(self.allowed) is not frozenset
                or (self.owner, self.fd) not in self.allowed):
            raise ValueError("invalid_writer_ownership")

    def audit(self, listing, *, explicit_exec=None):
        """Return immutable findings. Explicit exec exception is single-slot.

        The caller must independently collect a complete inventory while
        tasks are quiescent. This function neither acquires nor closes FDs.
        """
        writer_slot = (self.owner, self.fd)
        if explicit_exec is not None and explicit_exec != writer_slot:
            raise ValueError("invalid_exec_exception")
        findings = set()
        seen = set()
        holders = []
        for row in listing:
            if (type(row) is not Descriptor or type(row.holder) is not str
                    or type(row.fd) is not int or row.fd < 0
                    or type(row.identity) is not tuple or len(row.identity) != 2
                    or any(type(n) is not int or n < 0 for n in row.identity)
                    or type(row.writable) is not bool or type(row.cloexec) is not bool):
                findings.add("invalid_descriptor")
                continue
            slot = (row.holder, row.fd)
            if slot in seen:
                findings.add("duplicate_inventory_slot")
            seen.add(slot)
            if slot not in self.allowed:
                findings.add("unexpected_descriptor")
            if not row.cloexec and slot != explicit_exec:
                findings.add("missing_cloexec")
            if row.identity == self.identity:
                if row.writable:
                    holders.append(slot)
                if slot != writer_slot:
                    findings.add("unexpected_trace_pipe_holder")
            if slot == writer_slot and (row.identity != self.identity or not row.writable):
                findings.add("writer_identity_changed")
        if len(holders) > 1:
            findings.add("duplicated_writer")
        if holders != [writer_slot] and len(holders) <= 1:
            findings.add("missing_owned_writer")
        if seen != self.allowed:
            findings.add("inventory_mismatch")
        return tuple(sorted(findings))
