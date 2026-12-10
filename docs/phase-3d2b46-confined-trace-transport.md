# Phase 3D.2B.46 — owned trace transport preparation

Preparation only. This PR adds no migration and does not authorize any
run, dry run, VM connection, package installation, deployment, capture,
tracing, interface change, 3B or 3C. All execution switches remain false.
DrainInspector.verify() remains false.

## What is implemented in preparation code

- The offline trace ledger validates the fixed denied OUTPUT role, bound
  ready frame, distinct startup/trace/exit deadlines, byte bound, strict
  trace parser, sender-attempt agreement and absorbing failure.
- The owner accounts for one trace reservation at a time. Trace and ingress
  windows share the non-reusable nonce space, cannot overlap and cannot
  bypass the owner accounting seal. Generic process admission does not
  accept a trace role.
- The transport would create three distinct anonymous pipe pairs (ready,
  trace, sender) with close-on-exec and nonblocking read ends. It accepts
  no external pipe descriptor or numeric PID. It retains the owner record
  across allocation failures, checks pipe identities and modes, closes
  parent writer copies before polling and rejects substituted descriptors.
- The nonblocking poller requires one bound ready frame, raw trace bytes
  on the independent trace channel, and one bound sender completion frame.
  No arbitrary stdout data is accepted as the independent trace. It
  checks EOF on all three channels and exact direct-child pidfd exit and
  reaping before returning a non-authoritative candidate. The future
  sender adapter must supply the documented sender completion envelope.
- Owner-bound transport failures seal accounting and request the existing
  external containment owner. Containment attempts cleanup even when
  admission is sealed. An uncertain descriptor close is never retried
  by numeric fd. Uncertain operations remain outstanding.
- Tests use ordinary anonymous pipes in the offline test process,
  synthetic approvals, and mocked child reaping. They do not create a
  tracee, invoke strace, attach, connect to a network or alter a namespace.

## Mandatory independent blockers

| Requirement | Status |
| --- | --- |
| Kernel-enforced tracee confinement | Missing; no trace launcher |
| Owner-created trace pipe | Allocation and read-side ownership candidate implemented; exclusive writer inheritance/provenance unproved |
| Exact tracee ownership and reaping | Direct-child pidfd completion candidate implemented; actual tracee/namespace lifecycle and descendant proof missing |
| Deterministic descriptor cleanup | Parent transport cleanup candidate implemented; inherited descriptor cleanup and kernel drain proof missing |
| Runtime containment integration | Owner-bound failure and abort candidate implemented; final owner scheduling and live behavior unverified |
| No broad ptrace permission / arbitrary attach | Preserved; no ptrace allowance, attachment or tracer execution path added |

Both phase-handoff and kernel-confinement refusals are unconditional.
Neither a review flag nor a changed execution switch can authorize
transport admission, child binding or polling.

Do not promote any candidate into independent traffic evidence.
The next launcher review must establish a dedicated PID namespace and
private procfs (not merely an assertion about namespaces), exact
owner-created tracee identity, no unrelated visible tracees, zero caps,
no inherited host descriptors, fixed tool and dependency provenance,
and exclusive trace-writer inheritance. The sender must not inherit
the trace writer or be able to reopen or duplicate it. A fixed argv,
same UID, FIFO inode, pidfd readiness or successful wrapper exit alone
does not prove any of these properties. No broad ptrace allowance or
fallback attach mode is acceptable. Exact tracer/tracee launch,
termination and reaping must be reviewed before lifting the independent
kernel-confinement refusal.

The current sender/receiver scheduling and authenticated phase-handoff
controller are separate dependent slices. No link-up operation or
runtime admission is introduced here. The existing complete drain
block remains mandatory.
