# Phase 3D.2B.5B — lab-only persistent fencing journal

Independent of #52; based on merged #50. This increment adds a Linux
storage adapter, not integration with the mock model, helper, executor or
database. No new migration or dependency. No real network or privileged
operation, no service installation or provisioning script.

Fixed lab location /var/lib/isp-wg-helper-lab; NOT the future production
path. Operator must separately provision directory 0700, state and stable
lock files 0600, owned by dedicated non-root service UID/GID. Public API
refuses root, verifies root-owned non-writable ancestors opened relative
to descriptors, directory identity and mount, and accepts only ext-family
or XFS in this lab increment. Mount identity/type checks do not establish
actual hardware durability. No automatic creation of missing state or lock.
Private test-only opener permits disposable directories/CI filesystems.

Record is 60 bytes, big-endian: magic (8), version (2), recovery flag (1),
reserved zero (5), installation identity (16), resource identity (16),
signed nonnegative epoch (8), CRC32 (4). CRC is accidental corruption
detection only. IDs must be nonzero and match the expected identity.
Initial epoch zero can only be explicitly encoded offline; a missing
file never becomes epoch zero. Marker clearing is not supported.

The adapter retains one exclusive original lock descriptor, validates
named/descriptor inode, mode, owner, hard-link count and mount. Each
update verifies current disk contents/inode, requires strictly higher
epoch, creates journal.pending exclusively with nofollow, writes fixed
record, syncs file, rechecks state and identity, atomically renames,
syncs parent directory, re-reads and verifies exact committed record
and inode before acknowledging. Recovery marker set before ack. Any
failure stops the handle permanently. No automatic retry or cleanup of
pending files; their presence blocks restart until reviewed operator
recovery. An already renamed valid higher epoch stays burned after
uncertain acknowledgement. No rollback/reset or clean marker API.
Actual helper/supervisor must own exclusion across operation lifetime
and ensure quarantine before invoking this adapter; these are not
provided by filesystem checks.

Tests exercise fixed-format corruption, identity mismatch, real file lock
contention, monotonic restart, missing/unsafe state, replacement and
injected interruption at six protocol boundaries. Injections simulate
returned errors, not actual process kill or power loss. Tests run only
on disposable fixture directories; they never open the fixed lab path.
Real crash/reboot and storage power-loss validation, rollback recovery,
host identity, supervisor enforcement and authenticated DB issuance
remain separate review/lab gates. Synchronous filesystem calls may
block; timeout cannot preempt them. No live activation approved.
