# Phase 3D.2B.2A — Linux host lock adapter

This PR implements only the Linux host lock guard from the approved
lock-adapter design. The binary remains non-operational. No actual lock
is taken by the executable or default tests. No PostgreSQL connection,
network operations, router dial, capability, service install or migration.
The subsequent PostgreSQL adapter PR will change the generic lock
contract to async and integrate the two guards and explicit cleanup.

- Fixed operator-provisioned /run/isp-wg-agent, 0700 service UID/GID,
  non-root only. Root and /run must be root-owned, non-writable by
  group/others; both are opened without following links.
- Require /run and service files on the same local tmpfs mount.
  Descriptor-relative opens, device/inode comparison and statx mount-ID
  comparison reject replaced paths and unexpected submounts. Requires
  Linux 5.8+ with statx mount ID available; fail closed otherwise.
- Single fixed file isp-wg-agent.lock, mode 0600, no following links,
  no truncation, CLOEXEC and NONBLOCK. Verify type, UID, mode, one link
  and identity before and after std File::try_lock and before every use.
- No PID-file convention, unlock/reopen/reacquire, or unlink. Failed
  verification permanently stops the guard, which holds its descriptor
  until dropped. Deadline is an elapsed-time guard, not preemptive
  cancellation of synchronous local filesystem syscalls.
- A trusted operator must provision and protect the directory and never
  delete/replace the file while agents can run. Same-UID/root compromise
  is outside this cooperative lock threat model. The later async
  supervisor must own the host guard until the DB task has terminated.

Dependency: Linux-target-only rustix =1.1.6 with default features off,
explicit std, fs and process. Upstream MSRV 1.65; project Rust 1.97.
Use only safe descriptor-relative open, UID/GID and filesystem metadata
operations; use std for actual lock acquisition. New transitive package
linux-raw-sys 0.12.1; no direct libc or unsafe in the agent. Registry
checksums and dependency entries were taken from an existing published
Cargo.lock and adapted to the workspace's already locked compatible
versions; cargo --locked and security checks must confirm the graph.
Run cargo audit and manager-approved cargo deny checks before merge;
the existing repo CI already runs cargo audit. No claim of local
format/compile/test or dependency scan until actual results exist.

Default unit tests exercise the metadata policies without filesystem I/O,
plus zero-deadline refusal before any open. An ignored lock-only lab
test targets a different fixed directory and checks contention, release
and permanent stop. It must not be run without separate lab approval.
Remaining lab cases: two processes, wrong owner/mode, symlink/hardlink,
path replacement, non-tmpfs and mount mismatch. No physical router or
WireGuard interface is needed. Fencing and verified firewall isolation
remain mandatory gates before any activation. No migration number used.
