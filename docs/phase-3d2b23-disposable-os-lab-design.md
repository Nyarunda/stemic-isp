# Phase 3D.2B.23 — disposable OS lab design (rung 3)

**Status: design merged in PR #101 (608256c); amendments for review.
Rung 3 implementation and execution are NOT authorized.** Schema 34. This document consumes
no migration. Live MikroTik, WireGuard, firewall, TLS, RADIUS, payments,
SMS, automated activation and production changes remain blocked.

## 1. Objective and scope

Build on #88 (activation evidence contract), #99 (pure synthetic model)
and #100 (five mutation controls), plus the earlier execution-fencing,
watchdog and firewall designs (3D.2B.5/.6/.7). The next proof rung asks
whether a separately owned local resource can remain independently
contained, even when an old writer is stalled, lost, or uncertain.
It must distinguish actual observed OS state from synthetic authority.
It does not prove remote hotspot path coverage or native session expiry.

Propose three separately approved lab slices:
- 3A: closed-only topology, identity, capability, boot and management
  isolation evidence; no traffic allow gate or mutation of real devices.
- 3B: OS-owned exclusive synthetic resource and independently verified
  generation adoption, drain, process-loss and durable-record behavior;
  closed traffic path throughout.
- 3C: a separately approved short-lived, fixed synthetic traffic gate
  inside the disposable resource only, to measure expiration and
  containment. No service/session authorization or real router access.

No lab implementation PR may begin without explicit approval of the
particular slice, reviewed topology and dedicated disposable host.
Approval of this design is not approval to run any slice. A green
mock model cannot authorize real adapters or access.

## 2. Disposable topology and escape prevention

Use a dedicated disposable Linux VM on an owner-approved dedicated
lab host. It must NOT be the WireGuard hub VPS, any existing server,
a shared gateway, a CI runner (including a self-hosted runner), a
developer machine or any production environment. The actual host/provider,
VM identity and resource allocation are owner decisions, not selected here.
Record exact image, kernel, nftables and tool versions, VM identity and
resource limits before tests. Proposed baseline: Ubuntu 24.04 LTS,
pinned tested kernel/version to be approved rather than guessed.
No public ingress/egress, production credentials, DNS, real tunnel,
external routing, default route to production, shared host mounts or
forwarded privileged socket. The only management path is a VM console
outside the guest traffic experiment. Acquire reviewed packages from
an approved source before sealing the lab; test phase stays isolated.

Inside the VM, provision a dedicated resource namespace with synthetic
endpoints on both sides of its sole bounded transit paths. A second
unrelated synthetic resource and a separate management witness provide
positive connectivity controls. These fixtures must not route through
the lab resource. Traffic probes use synthetic payloads, IPv4 and IPv6,
and identified test flows only. No WireGuard interface, remote router,
customer traffic, TLS/RADIUS service or production database is needed
for 3A/3B/3C. Synthetic ordinary interfaces stand in for the later
transport; no claims about encrypted/decrypted WireGuard paths follow.
Any additional interface, route, bridge, offload or alternate path is
a fault. The operator must verify topology completeness, not rely on a
label or namespace name. VM management remains independent of all
resource rules and all test processes.

An outside-the-resource containment supervisor owns the synthetic
transit disconnect and ability to terminate the old writer. A separate
readback process pins the actual resource namespace descriptor.
Provisioner, enforcer and containment authority may not race arbitrary
mutations: a protected lifecycle protocol gives containment priority.
No change to host or unrelated resource firewall, forwarding or SSH.
Abort on unexpected identity, incomplete containment, unverified
management isolation, unsupported privilege boundary or host mismatch.

## 3. Roles, identity, and privilege review

Named appointments (owner to complete before lab implementation):
- Lab operator: **TBD — owner to nominate.** Responsible for isolation,
  provisioning review, controlled fault injection and emergency stop.
- Independent reviewer: **TBD — owner to nominate.** Must be distinct
  from the operator/implementer and independently validate raw redacted
  observations, negative cases and acceptance decisions.


| Actor | Permitted proposed authority | Explicit exclusion |
| --- | --- | --- |
| VM operator/provisioner | fixed lifecycle, initial closed baseline, emergency VM stop | no application control interface |
| Coordinator | typed synthetic requests and simulated authority facts | no resource/firewall mutation or reopen |
| Resource helper | one exclusive synthetic resource, protected local record | no firewall/enforcer privilege or arbitrary command |
| Independent observer | read-only observation of original process/lock and resource state | no mutation or authority issuance |
| Independent enforcer | fixed dedicated-resource default-deny policy | no initial namespace/host-wide authority, no caller rule text |
| Independent containment supervisor | close-only transit isolation and terminate/reap prior work | no grant or reopening |
| Independent readback/probe collector | exact pinned resource readback and synthetic traffic observations | no general mutation or authority issuance |

Distinct service identities, process incarnation, boot identity, exact
namespace/interface identity, original lock ownership, protected local
state and bounded IPC are required. A pathname/PID, caller assertion,
successful command ACK, cached watch value or mock proof is not an OS
identity or effective-state observation. If readback requires the same
namespace-scoped capability as mutation, use an operator-controlled
fixed readback process, not a claim of kernel-enforced read-only
netlink. Review the real effective privilege of every process and
descriptor; namespace-scoped capability is not table-scoped privilege.
No initial user-namespace administrative capability is delegated to
application services. If least privilege cannot be demonstrated, stop.

Use separate OS processes, not tasks in the helper runtime. Observer,
enforcer and failsafe have independent lifecycle management. Neither
helper nor coordinator may alter their state, kill them, inherit their
privileged descriptors or cause reopening. Recovery is an explicit
operator action; there is no reopen endpoint.

## 4. Fencing and durable generation experiment (3B)

Use an inert synthetic effect target with independently observed effect
identity, not a router operation. The sole helper holds the resource-side
exclusion guard through completion or verified termination. Model
generation/sequence, original lock/session, primary identity and
challenge with lab-only authority fixtures; no real database/TLS
verification is claimed. OS observations must actually prove old helper
termination and resource ownership, not substitute the fixture facts.

Provision a protected resource-local durable high-water record with an
explicit installation identity, version and recovery marker. A missing,
malformed, uncertain, restored or unverified record stays closed; no
implicit initialization or rollback. Crash/commit uncertainty burns the
attempted generation where the record proves it advanced; if the
high-water is uncertain, require independent retained history and
operator reconciliation. No automatic reissue or epoch catch-up.
Test the earlier atomic-persistence design on the chosen local
filesystem and record filesystem assumptions. A simultaneous rollback
of all trusted records is outside a local-only persistence guarantee.

Successor admission requires a strictly higher durable generation,
fresh identities/challenge, confirmed prior drain or independent
isolation and reaping, closed readback and explicit operator
authorization. Retain old in-flight identity until drain; stale
completion must not consume successor. No buffering/retry-to-open.
A delayed old request must not produce an effect after successor
adoption. A delayed old effect that cannot be proven terminated
prevents successor admission. Crash/reboot always starts closed.

## 5. Independent firewall proof (3A, then optional 3C)

3A is a closed-only experiment: dedicated namespace default-deny in
input, output and forward for both address families; no allow rules,
established-flow shortcut, alternate path or automatic reopen. Confirm
the independently read-back effective policy before any synthetic
traffic path becomes usable. On uncertainty independently disconnect
transit and retain isolation-unverified status until actual readback
and denial are confirmed. A close demand or netlink acknowledgment
alone is never closure evidence.

3C, if separately authorized, uses only fixed synthetic test endpoints
and the already approved closed topology. Any temporary allowance must
have a kernel-enforced expiry on every applicable path, not be
renewed by traffic, not be persistent and not depend on helper,
observer, DB or userspace scheduling to expire. The independently
verified capture time determines the maximum deadline; delayed
receipt cannot extend it. No real traffic, service access, dynamic
rule selectors or code to control live devices. Design an additional
slice-specific review before any implementation of the temporary
gate. The resource returns to its closed baseline after each case.

### Proposed exact 3C expiry primitive (not implemented)

Use Linux nftables kernel-resident named sets with per-element timeouts
(`NFT_SET_TIMEOUT` / `NFTA_SET_ELEM_TIMEOUT`, optionally an explicit
remaining expiration where supported), in the dedicated resource's
inet filter policy. Only fixed synthetic endpoint tuples may match an
unexpired element; every relevant input/output/forward packet in both
address families must pass that membership check. Default deny remains
in force. Use a timeout-aware backend (proposed hash set); the exact
backend and kernel build must be independently reviewed and verified.
No packet-path add/update, no renewal by traffic, no permanent element,
no general accept rule, flowtable, hardware offload or alternate path.

The netlink duration is expressed in milliseconds; Linux represents
expiry in jiffies and checks expiry against its kernel tick time.
The nominal timer granularity is 1000 / CONFIG_HZ milliseconds (for
example 4 ms at HZ=250 or 1 ms at HZ=1000), not guaranteed 1 ms merely
because the input is in milliseconds. Actual CONFIG_HZ, duration
conversion/rounding, lookup semantics and expiry behavior on the pinned
kernel are acceptance prerequisites. Userspace CLK_TCK is not CONFIG_HZ.
Expired membership must fail lookup even if garbage collection has not
yet removed the element. GC interval is not the authority lifetime.

Because the timeout is relative to kernel installation, reserve a
conservative margin for tick rounding, installation/commit delay,
clock correlation and probe uncertainty before setting the remaining
lifetime; no allowance if a safe positive remaining duration cannot
be proven. Readback must confirm the effective deadline is no later
than the earliest authorized capture deadline; uncertainty closes via
independent containment. Do not claim bounded installation delay or
five-second isolation until separately approved testing proves it.

Established TCP connections and conntrack-related packets do not
bypass the same per-packet gate. A connection entry may outlive the
gate, but it must confer no forwarding permission: all newly evaluated
packets, including retransmissions, ACKs and reverse-direction data,
are denied after expiration or closure. No claim of immediate socket
termination or deletion of conntrack state. Before expiry, positively
verify a bidirectional established synthetic TCP stream; retain the
connection and keep sending numbered data and ACK/retransmission
probes across the deadline, with new TCP and UDP probes as controls.
Verify IPv4/IPv6, local input/output and forwarding paths, independent
packet observation and drop counters, including with the helper and
enforcer stopped. Distinguish queued/in-flight packets from new
post-deadline gate decisions; unresolved attribution fails the case.
Keep GC delayed past expiry in a separately approved test and prove
lookup denial before cleanup, not merely deletion on a later dump.

Design references (not lab evidence): [nftables manual — sets and
timeouts](https://netfilter.org/projects/nftables/manpage.html),
[Netfilter element timeout documentation](https://wiki.nftables.org/wiki-nftables/index.php/Element_timeouts),
[Linux nf_tables expiry helpers](https://github.com/torvalds/linux/blob/master/include/net/netfilter/nf_tables.h)
and [Linux netlink timeout conversion and installation](https://linux.googlesource.com/linux/kernel/git/torvalds/linux/+/bc62f5b308cbdedf29132fe96e9d591e526527e1/net/netfilter/nf_tables_api.c).
These upstream references describe the proposed primitive; the chosen
VM kernel source/version and actual behavior still require review.

Boot installs and independently verifies closed baseline before
traffic paths are available. Reboot must not restore an open element,
prior monotonic timestamp or admitted process identity. A root-owned
fixed lifecycle mechanism outside the resource handles emergency
containment. An uncertain write never triggers permissive rollback.
Keep protected redacted evidence even when the observer fails.

## 6. Acceptance matrix (proposed, unexecuted)

Each case needs initial conditions, independent identity/state
observations, synchronized fault marker, effect/traffic measurements,
outcome and exact run/version. Positive controls must prove probes can
detect an allowed synthetic path and unrelated/management connectivity;
an absent packet or broken probe alone is not evidence of denial.

| Case | Slice | Required result |
| --- | --- | --- |
| Clean boot/reboot, missing/corrupt baseline | 3A | closed before traffic; no restoration of prior authority |
| Wrong boot, namespace, interface, process or privilege | 3A | refuse, contain, no adoption by name |
| Default-deny readback and traffic, IPv4/IPv6 both directions, all relevant hooks | 3A | complete independent readback and denial; unrelated path remains usable |
| Unexpected link/rule, partial dump, uncertain policy write | 3A | containment; no success from ACK; no blind repair |
| Observer/enforcer death, stall, disconnect | 3A | closed baseline remains effective, management preserved |
| Loss of original lock/session; primary change/unknown authority | 3B | no new effect; synthetic authority failure is not actual DB failover proof |
| Old helper stalled, killed, disconnected; operation uncertain | 3B | no successor until verified drain/isolation and reap |
| Stale/replayed/gapped/wrong-generation work; old completion after successor | 3B | no later effect or consumption of successor |
| Crash during durable record write, missing/corrupt record, restored lower epoch | 3B | refuse or recover only above verified high-water; no reuse |
| Repeated recovery after burned generation; absent/revoked authorization | 3B | remain closed; no retry-to-open |
| Delayed proof and deadline boundary; new and existing synthetic flows | 3C | no acceptance at or after allowed deadline; independent capture |
| Established bidirectional TCP across expiry; ACKs, retransmissions, new TCP/UDP, IPv4/IPv6 input/output/forward | 3C | positive control before expiry; post-deadline packets denied even with existing conntrack entry and helper/enforcer stopped |
| Expired element before delayed garbage collection | 3C | independent traffic denial before cleanup; no dependence on GC interval |
| Helper/observer/enforcer stopped or stalled during bounded allowance | 3C | kernel expiry/containment within approved residual bound |
| Abrupt reboot during allowance; uncertain close | 3C | closed on reboot; no inherited grant |
| Management/unrelated positive controls during every fault | all | remain usable; any failure aborts the experiment |

No use of a production host as a negative test. Failed containment,
unknown result, missing independent observation, incorrect privilege
or incomplete probe coverage is a failed or inconclusive case, never
a pass. No automatic retry that could reopen the resource.

## 7. Measurement and review

For 3C, proposed target remains no residual acceptance beyond 5 s
from the last verified independent capture; the target is not a
measured guarantee. Record monotonic capture, actual requested and
effective deadline, fault injection marker, last accepted packet,
first verified denied probe, observation uncertainty and probe
interval for each path. Use independent continuous probes and
readback, not controller-reported latency. Account conservatively
for sampling uncertainty; if the upper bound cannot be established
within 5 s, report unverified/fail. Do not extend the bound to make
a test pass. Report individual runs, worst observed upper bound,
not only a percentile. Agree probe rate, clock source, timebase
correlation and measurement error before 3C approval.

Proposed repeated fault cases: at least 30 independent iterations
per timing-sensitive case, including idle and loaded synthetic
process scheduling; reboot/persistence boundaries reviewed
separately. If all 30 trials of one case are independent and have the
same underlying failure probability, zero failures gives a one-sided
95% exact binomial upper bound of 1 - 0.05^(1/30) = 9.50% (roughly 10%,
the rule of three). It does not establish a zero failure rate or a
five-second guarantee; correlated, nonrepresentative or nonstationary
runs need not support even that bound. Treat 30 clean repetitions as
a lab gate only, not reliability certification. Any observed failure
or inconclusive case fails the gate. No production capacity or latency
claim. Record actual test wall time, CPU, RAM, OS versions and
sample sizes if measured. Keep redacted per-run evidence, result
manifest and failed/inconclusive cases. No raw secrets or packets
in shared artifacts. Independent reviewer must verify evidence
against the planned criteria and explicitly sign off.

## 8. Stop conditions, cleanup, and decisions

Before any lab implementation require owner approval of:
1. Exact disposable VM/image/kernel and console access, isolated
   resource topology and prohibition on public/production connectivity.
2. Reviewed process identity, privilege and independent containment
   model, including actual readback authority and lifecycle ownership.
3. 3A closed-only scope and acceptance matrix. 3B and 3C each require
   additional explicit approval after prior evidence is reviewed.
4. Local durable-record failure model, retained high-water assumptions
   and exact inert synthetic effect target for 3B.
5. Probe uncertainty, residual bound, repetition plan and fixed
   synthetic allowance scope before 3C.

No commands, service units, firewall rules, kernel adapters, lab
provisioning, migrations or execution are delivered in this PR.
Cleanup is operator-controlled: close/verify and disconnect resource,
terminate/reap all lab processes, verify unrelated/management controls,
retain redacted evidence, destroy VM. If containment is uncertain,
stop via independent console; do not reuse the VM or relax policy.

Prerequisite before any rung 3 implementation: complete and review
additional synthetic mutation controls for failed-recovery generation burn,
strict generation increase and successor completion identity in this
review follow-up (test-only changes plus documentation). Each mutant
must compile and fail its designated focused test; results pending CI. The pure model
remains unchanged unless a demonstrated model flaw needs a separate
review. Rung 4 remote hotspot/native expiry and actual activation
need a different design and explicit authorization; none follows
from this lab's results.
