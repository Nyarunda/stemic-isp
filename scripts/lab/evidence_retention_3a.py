"""Protected local readback evidence retention candidate, preparation only."""
import json
import os
from pathlib import Path
import re
import stat
import time

import closed_only_3a as lab
import launcher_3a as launcher
import owned_process_3a as owned
import probe_evidence_3a as evidence

EXECUTION_READY = False
ROOT = Path("/var/lib/stemic-lab/3a")
MAX_BATCH = 64
MAX_TOTAL = 4096
MAX_BYTES = 262144


def require(condition, reason):
    lab.require(condition, reason)


def gate():
    require(EXECUTION_READY, "preparation_only_execution_blocked")
    owned.gate()


def encode_batch(samples, previous, phase):
    """Only exact redacted reader frames; no arbitrary local log content."""
    require(phase in ("down", "up") and isinstance(samples, list)
            and 0 < len(samples) <= MAX_BATCH, "invalid_retention_batch")
    seq = 1 if previous is None else previous["sequence"] + 1
    for sample in samples:
        require(sample.get("phase") == phase and type(sample.get("sequence")) is int,
                "retention_phase_or_sequence_mismatch")
        evidence.validate_sample(sample, seq, previous)
        previous = sample
        seq += 1
    data = (json.dumps(samples, sort_keys=True, separators=(",", ":")) + "\n").encode()
    require(len(data) <= MAX_BYTES, "retention_batch_too_large")
    return data, previous


class LocalSink:
    """Exclusive boot/generation directory; no overwrite, repair or retry.

    The operator precreates the protected parent. Each successful ACK
    follows a complete write, file fsync and directory fsync. Actual
    storage durability and mount properties remain dry-run requirements.
    """
    def __init__(self, a, generation):
        gate()
        owned.ext.contain.context(a)
        require(a.get("retention_reviewed") is True
                and lab.integer(generation) and 0 < generation <= 2**63 - 1,
                "retention_not_reviewed")
        boot = a["boot_id"]
        require(isinstance(boot, str) and re.fullmatch(
            r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}", boot), "invalid_boot_binding")
        require(Path("/proc/sys/kernel/random/boot_id").read_text().strip() == boot,
                "retention_boot_mismatch")
        launcher.verified_directory(ROOT)
        parent = os.open(ROOT, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC)
        name = "run-" + boot + "-" + str(generation)
        try:
            require(os.fstat(parent).st_mode & 0o777 == 0o700,
                    "retention_parent_permissions")
            os.mkdir(name, 0o700, dir_fd=parent)
            os.fsync(parent)
            self.fd = os.open(name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
                              | os.O_CLOEXEC, dir_fd=parent)
        finally:
            os.close(parent)
        self.identity = lab.identity(os.fstat(self.fd))
        self.boot = boot
        self.generation = generation
        self.previous = None
        self.total = 0
        self.failed = False

    def accept(self, samples):
        gate()
        if self.failed:
            return False
        try:
            info = os.fstat(self.fd)
            require(lab.root_owned(info, stat.S_ISDIR) and info.st_mode & 0o777 == 0o700
                    and lab.identity(info) == self.identity, "retention_directory_changed")
            require(Path("/proc/sys/kernel/random/boot_id").read_text().strip() == self.boot,
                    "retention_boot_mismatch")
            data, last = encode_batch(samples, self.previous, "down")
            require(self.total + len(samples) <= MAX_TOTAL, "retention_limit")
            # Include boot/generation in the local envelope, not in repository
            # or exported logs. No raw addresses, credentials or PIDs.
            envelope = (json.dumps({"boot_id": self.boot, "generation": self.generation,
                                    "samples": json.loads(data)}, sort_keys=True,
                                   separators=(",", ":")) + "\n").encode()
            require(len(envelope) <= MAX_BYTES, "retention_batch_too_large")
            name = "down-%08d-%08d.json" % (samples[0]["sequence"], last["sequence"])
            fd = os.open(name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
                         | os.O_CLOEXEC, 0o600, dir_fd=self.fd)
            with os.fdopen(fd, "wb") as file:
                require(file.write(envelope) == len(envelope), "retention_short_write")
                file.flush()
                os.fsync(file.fileno())
            os.fsync(self.fd)
            self.previous = json.loads(json.dumps(last))
            self.total += len(samples)
            return True
        except Exception:
            # Preserve partial local evidence; never acknowledge or overwrite.
            self.failed = True
            return False

    def close(self):
        os.close(self.fd)


def retain(children, reader, sink):
    """Actual stream retention binding; no success from arbitrary callback."""
    gate()
    require(isinstance(children, owned.OwnedChildren)
            and isinstance(reader, owned.stream.BoundReader)
            and isinstance(sink, LocalSink), "invalid_retention_binding")
    children.check_owner()
    def transfer():
        reader.stream.retain_samples(sink.accept)
        return True
    return children.tracked("retain_readback", transfer)


def final_flush(owner, reader, sink):
    """Best effort AFTER close/drain returns, never an admission or ACK.

    Keep originals and failure latches even when writing succeeds.
    No retry of a failed sink; no claim of bounded fsync latency.
    """
    gate()
    if (not owner.latched or not owner.containment_returned
            or owner.final_flush_attempted or reader is None or sink.failed):
        return False
    owner.final_flush_attempted = True
    try:
        samples = reader.stream.samples
        if not samples:
            return True
        return sink.accept(json.loads(json.dumps(samples))) is True
    except Exception:
        return False


def drive(a, group, allowed, children, sink, generation, witness_state, stopping, *, monitor):
    """Candidate owner loop with actual accounting and retention binding.

    No startup or service entrypoint. The final lifecycle must supply
    authenticated pins, a bounded witness adapter and independent stop
    wiring. Synchronous filesystem latency must be measured before use.
    """
    gate()
    # Local import avoids circular module initialization.
    import systemd_lifecycle_3a as systemd
    require(isinstance(monitor, systemd.ServiceMonitor) and monitor.a == a,
            "wrong_owner_monitor_binding")
    require(isinstance(children, owned.OwnedChildren)
            and isinstance(sink, LocalSink) and sink.boot == a["boot_id"]
            and sink.generation == generation, "wrong_runtime_retention_binding")
    boot = int(sink.boot.replace("-", ""), 16)
    require(boot > 0, "invalid_boot_binding")
    owner = owned.bind(a, group, allowed, children)
    reader = None
    try:
        supervisor, reader = children.bind_readers(boot, generation)
        inventory = None
        if a.get("inventory_stream_reviewed") is True:
            from inventory_stream_3a import OwnedInventory
            inventory = OwnedInventory(a, children)
        while not owner.latched:
            if stopping():
                return owner.contain("owner_stop")
            monitor.check()
            status, deadline = witness_state()
            owned.runtime.owner_step(owner, supervisor, reader, boot, generation,
                                     status, deadline)
            if not owner.latched and inventory is not None:
                inventory.poll_once(owner)
            if not owner.latched:
                if not retain(children, reader, sink):
                    return owner.contain("readback_fault")
                monitor.progress(owner, supervisor, reader, boot, generation)
                time.sleep(owned.ext.contain.POLL_MS / 1000)
        return owner.result
    except Exception:
        return owner.contain("uncertain")
    finally:
        # The containment path has completed before any final storage I/O.
        # This cannot clear uncertainty or delay the initial close/drain.
        if owner.containment_returned:
            final_flush(owner, reader, sink)


def run():
    raise lab.Blocked("preparation_only_execution_blocked")


if __name__ == "__main__":
    run()
