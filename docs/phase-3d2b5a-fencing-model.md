# Phase 3D.2B.5A — pure mock fencing model

Implements the first mock-only increment of merged #43. No filesystem,
database, IPC, process, network, firewall or kernel adapter. The executable
is unchanged. No migration, grant, dependency or billing modification.

The model consumes explicitly simulated independent evidence and an
in-memory journal. The mock identities stand for installation/resource,
primary, session, controller, connection and challenge; none is a real
authentication credential. The record is explicitly provisioned for tests
and carries a high-water epoch and recovery marker. Admission requires a
higher committed issued epoch, original lock/ownership evidence,
independent quarantine and prior drain. A separate persistence transition
requires fresh evidence and matching journal before activation. Uncertain
write acknowledgement stops the model and retains the written high-water.

Only one model permit may be outstanding; fields private and non-cloneable.
The model consumes the exact next sequence before simulated dispatch.
Each operation requires a new independent verification sequence, current
revision, complete new observation and fresh capture within the five-second
window. It recomputes the bounded domain plan for each operation instead
of authorizing an entire batch from cached state. Adds are impossible
while a removal is planned. Completion requires actual-termination
evidence in the simulation and a new post-dispatch observation showing
the exact add or absence. Timeout, stale proof, mismatched identity,
replay/reorder, overlapping request, malformed snapshot or uncertain
completion stops the incarnation. In-flight bookkeeping survives stop;
a modeled independent quarantine and drain acknowledgement is required
before guards may be released. There is no resume in the same incarnation.

Deliberate conservative choices: quarantine required for all modeled
operations, one plan per operation, five-second proof/dispatch window,
fresh verification sequence even at persistence and completion, and
permanent stop on invalid input. The recovery marker is never cleared in
this increment; verified clean journal persistence is a later adapter
increment. No report or path-opening method exists.

Limitations: public MockEvidence/MockDrain are simulated facts, not
proofs; separate model instances are not actual exclusive resource
holders. Real journal, session binding, primary/host proof, independent
quarantine and old-operation termination must be enforced by future
reviewed adapters. This model cannot stop an actual kernel call, revoke
a socket, persist data or authorize a real operation. Do not wire it to
live networking. Deadline values remain unmeasured. Actual fencing
requires separate lab and owner activation approval.
