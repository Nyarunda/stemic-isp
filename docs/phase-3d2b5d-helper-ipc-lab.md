# Phase 3D.2B.5D — lab-only helper IPC

No executable, listener service, real DB client, report, mutation,
capability, network activation or new migration. Reuses merged fencing.rs
and fencing_journal.rs unchanged. Public lab entry accepts only a
supervisor-supplied already connected Unix stream; never binds, creates,
unlinks or opens a client-chosen socket. Refuses root and same helper UID
as peer, checks SO_PEERCRED via Tokio, expected UID/GID/PID, fixed local
pathname and root-owned non-writable ancestors, socket owner/group/mode.
This is not proof of accepted-descriptor origin: the trusted supervisor
must provision the listener and protect descriptor provenance. Actual
socket activation and process-incarnation proof need separate review.
The public entry opens only the existing fixed lab journal path.

Wire format: 70 bytes, version 1, operation 1 add or 2 remove, then four
positive big-endian i64 fields (epoch, sequence, revision, observation
sequence), 32-byte peer key, 4-byte IPv4 address (zero for remove).
Responses two bytes (version, ack or reject); no secrets, raw command,
path, interface, port, caller-supplied evidence or arbitrary payload.
No variable allocation based on wire data, no concurrent dispatch.
A partial frame, EOF or timeout ends the single-use session. Reads and
writes have a five-second timeout. No retries; an uncertain reply does
not permit resubmission. A new connection needs a new admitted epoch.
The lab session has no independent scheduled watchdog; idle read is
bounded, the model checks its supervisor lease before/after the read.

The separately injected evidence source is a **mock harness**, not a
database or host authority. It supplies evidence and complete snapshots
independently of the request; its synchronous methods must be bounded.
Admission first checks real journal high-water and simulated committed
authority, writes/syncs/re-reads the higher epoch and recovery marker,
then rechecks simulated evidence before acknowledging. Failed proof
after persistence burns that epoch. The unchanged fencer only accepts a
zero initial MockRecord, so the in-memory journal is explicitly a
single-run shadow; it never overrides the real journal high-water.
Each simulated command verifies disk, uses the fencer to authorize the
current plan and consumes one permit; completion requires separate
simulated evidence and post-operation observation. No effect is
performed; the ACK is simulation only and never a readiness report.
A public lab helper still cannot run without a harness and supervisor.

Tests use disposable Unix socket pairs and a fake journal; #53 separately
tests real journal persistence. The public fixed-path entry is not invoked
by tests. Real service UID/path provisioning, socket provenance,
independent DB verifier, protected journal integration lab, timeout and
cancellation under real I/O, supervisor quarantine, real TLS and actual
power-loss validation remain separate gates. Synchronous filesystem
calls cannot be preempted. No live effect exists, so dropping the lab
session cannot leave a real mutation in flight. Do not reuse this
cleanup policy for a real executor.

## Operator setup plan (documentation only; not authorization)

- On an isolated disposable host/database, identify the designated
  primary and generate nonzero installation/resource/primary UUIDs
  outside the application. Keep the values in protected operator
  configuration; verify against the journal identity. The database
  installation singleton in 0019 is write-once; no restore/reset path.
  Do not insert it on a production database from this document.
- Provision separate dedicated non-root controller/helper UIDs and
  restricted socket access group. The supervisor, not either caller,
  provisions /run/isp-wg-helper-lab and the fixed listener socket;
  root-owned non-writable parents, socket helper-owned, mode 0660 and
  controller group. No client-provided paths or automatic unlink.
  Journal /var/lib/isp-wg-helper-lab remains helper-owned 0700 with
  pre-provisioned 0600 state and stable lock files; encode initial
  record offline on clean quarantined resource only. Never initialize
  a missing existing journal or remove pending evidence automatically.
- Database administrator provisions separate LOGIN roles isp_wg_agent
  and isp_wg_verifier, NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION
  NOBYPASSRLS, no application or migrator membership, no direct table
  rights. The agent-to-migrator INHERIT TRUE, SET FALSE direction is
  the narrow statistics visibility contract of #57. Do not grant broad
  pg_read_all_stats. Review database CONNECT and schema USAGE, PUBLIC
  privileges and role memberships explicitly. Use separate protected
  TLS VerifyFull credentials; never put passwords in source or logs.
- **No runtime EXECUTE grants now.** After separate approval and an
  independently verified real helper protocol, agent would receive only
  necessary bound wrapper EXECUTE and schema USAGE; verifier only
  bound verify wrapper EXECUTE. No raw 0016 functions or direct
  table access. Reporting remains separately gated on post-mutation
  evidence and helper persistence. The current mock IPC is not enough
  to authorize grants, reporting enable or production activation.
- Verify all local/DB roles, paths and identities, keep reporting
  disabled, quarantine closed and no kernel capabilities. Explicit
  owner lab authorization and independent firewall/supervisor review
  are required before connecting these components for real.

No firewall, Router Manager or adaptive monitoring implementation
belongs to this PR. Each requires its own approved design first.
