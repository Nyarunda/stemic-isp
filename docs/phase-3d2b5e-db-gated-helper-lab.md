# Phase 3D.2B.5E — DB-gated simulated helper

This draft stacks on PR #61 and incorporates PR #59's IPC module and
protocol documentation. Review both dependencies before merging. Reconcile
the branches after their final review rather than merging this stack as
a substitute for separate dependency approval.

The optional run_db_gated_lab entry takes an expected epoch and binding
from a trusted supervisor, not from the IPC frame. It checks the fixed
local endpoint before opening the independent verifier connection.
It uses the protected VerifyFull TLS profile from #61, a single original
connection and non-cloneable DB evidence. Each check consumes the token
against the exact installation/resource/primary/controller/challenge
and epoch, enforcing increasing consecutive proof sequence numbers.
No SQLx proof becomes a MockEvidence value. The existing mock-only
run_lab path remains separate and cannot be selected from the wire.

The lab helper checks DB authority before persisting a higher epoch
and again after durable persistence and reread, before simulated
admission ACK. A failure before persistence does not advance the
journal; failure after persistence burns the epoch. It independently
checks the DB before simulated operation authorization and before the
simulated completion check. Disk and the model's independent simulated
observations are still required. Error returns terminate the public
session; cancellation drops the stream, verifier and journal. The
existing verifier does not reconnect. There is no real mutation,
reporting, issuer, runtime grant, new migration, executable wiring or
socket listener. An ACK in either path is only a simulated ACK.

New tests inject gate errors before and after persistence and before
and after simulated operation authorization. They check journal epoch
and lack of an ACK; they do not claim to exercise SQLx or TLS.
The existing mock tests and #61 unit tests remain relevant. All code
requires fresh CI review; no local compiler was available.

## Remaining implementation gates

- Review and reconcile #59 and #61; run full CI for the integrated
  stack, including Rust format, lint, build and unit tests.
- Implement issuer on the original lock-owning connection, authentic
  descriptor provenance, process incarnation and real independent
  host/resource evidence. Do not replace these with MockEvidence.
- Design independent watchdog/quarantine: default closed, independent
  observation and bounded leases, latched faults, no automatic reopening
  or cleanup based solely on database health. Specify ownership,
  recovery, fencing and failure tests before implementing a real firewall.
- Router Manager: separately review tenant-scoped device identity,
  verified TLS, desired/observed state, reconciliation, idempotency,
  bounded per-device work, audit and rollback; no live changes here.
- Adaptive monitoring: separately review bounded concurrency and queues,
  jitter/backoff, resource limits, tenant fairness, freshness and
  hysteresis; monitoring must not grant mutation authority.
- Separately authorize disposable real TLS/database/journal/resource
  lab with dedicated non-root roles, least privilege and default closed
  quarantine. Test wrong CA/hostname, wrong role/primary, session loss,
  cancellation, stale evidence, replay, power loss and failure recovery.
  No runtime grants or production authorization are implied.
