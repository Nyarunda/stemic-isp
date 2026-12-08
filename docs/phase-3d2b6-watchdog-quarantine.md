# Phase 3D.2B.6 — watchdog and quarantine design

The watchdog policy is independent of the helper request loop. It begins
with a quarantine demand, observes only independently supplied simulated
facts, and latches the first fault permanently. Exact installation,
resource, supervisor, process incarnation and epoch are required.
Sequences must be consecutive, capture times strictly increasing and
within the current incarnation. A five-second lease expires at the
capture-time deadline, not at receipt. Timer checks run every 250 ms
with missed ticks skipped. A healthy result is ObserveOnly, not a
permission to open traffic, dispatch work or release locks.

The Tokio lab runner takes a bounded channel and publishes an advisory
watch value. It latches on observer disconnect or elapsed lease even
without IPC requests. Tests exercise invalid observations, replay,
incarnation changes, loss of authority, process loss, stalled progress,
expiry and channel closure. The timer is not an OS-level guarantee:
scheduler stalls, cancellation and process death may leave the last
published value stale. Consumers must not authorize work from that value.
No real observer, executable, grant, capability or firewall rule exists.

## External watchdog and firewall design (review gate)

- Separate non-root observation service from a narrowly privileged
  quarantine enforcer. Independently authenticate the supervisor and
  process incarnation, resource identity, original lock and database
  verifier. Do not accept controller-provided health flags as evidence.
- Start with an operator-provisioned default-deny quarantine for the
  specific resource. Do not change the host-wide forwarding policy,
  management path, unrelated interfaces or other tenants.
- Keep the actuator independent of database availability. Loss of
  observation, process, timeout, channel, verifier or actuator health
  must leave the resource quarantined. A command acknowledgment is
  not evidence that isolation actually took effect.
- Independently read back the effective rule state in the exact network
  namespace and verify traffic isolation in a disposable lab. No
  automatic reopen, reset or rollback to permissive policy on failure.
- A recovery request requires new authenticated supervisor/process
  identity, strictly higher durable epoch, prior operation termination,
  independent readback of quarantine, and explicit authorization.
  No healthy observation releases a guard or allows reopening.
- Specify a bounded resource-scoped rule ownership and atomic update
  strategy, fail-closed handling of uncertain writes, reboot persistence,
  timeout/cancellation semantics, privilege boundary and audit events
  before implementing a kernel adapter.

## Acceptance gates

Review the design and approve the actual OS isolation mechanism and
disposable host. Demonstrate independent process death and scheduler
stall handling, observer disconnect, stale/replayed observations,
database failover, namespace/interface replacement, wrong identities,
partial and uncertain firewall changes, reboot, and preservation of
management/unrelated traffic. Prove closure by independent readback
and traffic tests. No deployment or privilege changes authorized by
this model.
