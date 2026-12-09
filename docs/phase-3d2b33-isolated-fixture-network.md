# Phase 3D.2B.33 — R03–R05 isolated synthetic networking

**Preparation only. No run approval.** Base main 5d368ba; schema
34. All eight existing execution switches plus the new networking
switch remain False. No VM connection, privileged operation,
root dry run, packet transmission, 3B or 3C. Owner self-review
remains the explicit independence exception.

## R03 and R05: down-only topology and configuration

When the optional probe role extension is supplied, the reviewed
provisioner candidate creates two additional down-only namespaces
and a single veth pair, with pins control-left.net and
control-right.net, and interfaces sl3a_cl and sl3a_cr. These are
connected only to each other. The existing resource and two
peer namespaces and their exact manifest contract are unchanged.
There is no host or management connection. The probe extension
requires explicit down-network preparation authorization in the
local bootstrap record, in addition to existing interlocks.
The candidate is not an active approval.

The new endpoint manifest derives exact synthetic host offsets
from existing reviewed documentation prefixes; no new IP literals
or actual VM addresses are committed. Every endpoint has a fixed
namespace pin, ifindex, distinct observed unicast MAC, dedicated
role IDs and both address families. Control addresses reuse the
left documentation prefix only in the isolated control pair.
Reciprocal FD-bound namespace IDs and veth peer indices are checked
before accepting the control manifest.

The down-only configuration plan contains:
- IPv4 and IPv6 forwarding enabled solely inside resource.net,
  disabled in the four endpoint/control namespaces.
- Per-link IPv6 DAD and DAD transmissions off, autoconfiguration,
  router advertisements, redirects and solicitations disabled;
  existing link-local generation policy remains unchanged.
- IPv6 addresses with nodad; fixed IPv4 and IPv6 addresses on all
  six veth ends, with permanent static neighbour entries in
  both directions of each of the three isolated pairs.
- Only exact opposite-peer host routes through the corresponding
  resource end, in the two peer namespaces. No default route,
  NAT, host forwarding, or ACCEPT rule. Resource and control
  connected routes use their own interfaces.

The provisioner has a disabled down-only candidate adapter for
these settings, addresses, neighbours and host routes. It checks
the host context, fixed namespace pins and complete down inventories
before and after each fixed command. It reads back each sysctl.
Any uncertain or failed operation stops; no guessing, retry-to-open
or blind rollback. Commands completing does NOT certify full
network configuration. The candidate retains false
fixture_network_reviewed, fixture_network_configured and
linkup_authorized flags. The pure normalized readback comparator
is not a kernel collector; independent acquisition of full
addresses, routes/rules, neighbours, offload and pinned identities
still belongs to follow-up integration. The actual kernel may
reject address, neighbour or route setup on down links, or flush
entries on transition. This is an untested candidate; stop on
failure and review a correction, not a weakened acceptance rule.

## R04: controlled link-up boundary

No link-up executor is introduced. The offline readiness contract
requires distinct independent-reader and external-lifecycle-owner
observations with an exact set of claims, matching boot and
lifecycle generation and fresh captures. Proposed freshness limit
is one second; actual feasibility and bounds must be measured.
It returns a review candidate, not a grant, lease or authorization.
It cannot authenticate caller-provided observations.

Before any real link-up, independently verify exact closed DROP
policy, pinned topology, all links down, actual static neighbours,
DAD disabled, routing/forwarding, role boundaries, no management
path, no latch or pending operation, and live independent reader,
supervisor and external lifecycle owner under exclusive ownership.
The real fixed-action link-up adapter must serialize with containment
and recheck live evidence before each transition; recheck firewall,
carrier, routes, neighbour state and actual IPv6 link-local forms
after each transition. The existing down-only readiness checkpoint
cannot serve as a multi-step link-up lease. Any loss or ambiguity
demands close-only containment. No resource ACCEPT rule, even for
calibration.

**Isolation unverified, use the console** if identity cannot be
verified. Attempt the other verified peer independently. Never
guess a target. Refresh all approval digests against the exact
reviewed commit and installed bytes before any separately approved
dry run; no digest refresh is itself approval. The protected
bootstrap/candidate now include fixture_network_sha256.

## Remaining integration and gates

R03/R05 have a configuration candidate and offline regressions;
actual kernel behaviour and independent verification remain OPEN.
R04 has an offline contract only; actual link-up is intentionally
blocked until the external lifecycle owner and independent reader
are integrated. Existing observer topology handling of IPv6
link-local after link-up is still unresolved; review actual fixture
evidence before changing the ordinary worker policy.

The next review is follow-up 3, R06/R13 (independent packet
witness and readback integration). Follow-up 4 must complete
scoped actuator, independent lifecycle and systemd/no-restart
review, whole-tree cleanup and failure handling. Follow-up 5
must not start until follow-ups 1–4 are reviewed and merged; it
must include the final runtime adapters (including controlled
link-up), verified teardown of resource AND controls, previous-
boot approvals refused/removed, boot-closed evidence and root
dry-run protocol. Parallel closure before 3C remains a separate
gate. The R01–R17 checklist remains binding. No run decision
has been made.

Offline CI tests fixed control identity, manifest overlap,
static neighbours, DAD and forwarding scope, exact host routes,
normalized readback, readiness claims and freshness, and execution
interlocks. No real OS action in these tests. Green CI is not
actual VM proof.
