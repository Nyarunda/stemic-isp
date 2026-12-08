# Phase 3D.2B.7 — firewall quarantine design

Status: proposed, design only. No firewall, service, namespace, privilege,
database or network change is authorized. PRs #59, #61, #63 and #64 are
merged prerequisites, not evidence of real fencing. Activation remains
BLOCKED pending independent lab verification and explicit owner approval.

## 1. Exact isolation mechanism and scope

Propose one dedicated Linux network namespace per fenced gateway resource
(illustrative name: isp-wg-r-<resource UUID>) and one resource-owned nftables
inet table named isp_quarantine inside that namespace. The operator records
installation/resource UUID, namespace identity (boot ID and nsfs device/inode),
interface identity and topology in protected configuration. Names are labels,
not identity. A replacement namespace or interface fails admission.

The WireGuard interface must be created in this namespace, not moved from
the host: WireGuard's UDP socket retains its birth namespace. Both the
encrypted transport and decrypted forwarding must be within the fence.
The resource has a dedicated veth transit link, no shared bridge, no
alternate interfaces, and no host management interface. Host routing and
transit policy are fixed operator prerequisites, outside this enforcer.
No shared namespace across tenants or independently fenced resources.
For a shared gateway topology this design is NOT applicable without a
separate review and isolation redesign.

In the resource namespace, input, output and forward base chains default
to DROP for IPv4 and IPv6. No established/related bypass, flowtable,
hardware offload, bridge bypass or alternate routing around the hooks.
For this phase there are no allow rules. A later separately approved
active design may allow only an explicit fixed tuple of resource paths,
each conditioned on a kernel-enforced short-lived gate; it must cover
both new and established traffic in every direction. No broad accept
rule, permanent allow element, or controller-supplied selector.

The enforcer obtains a netlink socket only in the pinned resource namespace.
It cannot enter the initial host namespace or another tenant namespace.
The kernel capability is namespace-wide, NOT table-specific; consequently
the namespace must be dedicated and contain no other policy to protect.
The enforcer uses only the fixed table, chains and gate elements in its
implementation. A mismatched layout or unexpected rule is a fault, not a
reason to flush or adopt existing rules. Root/operator compromise is
outside this boundary; host-level isolation and ownership are prerequisites.

## 2. Management lockout protection

Management SSH, console, database/verifier traffic and the observer/control
plane are on the host management network outside the resource namespace.
The enforcer does not modify host forwarding, routes, host firewall, SSH,
management links or any unrelated tenant. The transit link is never the
operator's sole path. Before any future deployment, demonstrate a separate
console/out-of-band access path and a second operator's ability to inspect
the resource while it is quarantined. A false-positive quarantine may
interrupt this resource's customer traffic, but cannot be allowed to
interrupt operator access. If this topology cannot be demonstrated, do not
deploy.

Controller and helper have no firewall capability, enforcer command socket
for reopening, or permission to change service state, files or leases.
They may raise a close-only request (or simply cease work). No request
from them, payment, healthy database status or retry can open the fence.
Recovery is an operator-only procedure (section 8), not a remote endpoint.

## 3. Boot ordering and reboot

A root-owned provisioning unit creates/verifies the dedicated namespace
and installs the closed table before creating or raising any WireGuard
interface, transit link or resource route. The gateway startup unit must
Require and be After successful provisioning and independent closed-state
readback; the observer/enforcer cannot mark a gateway ready by themselves.
Links remain down on any missing prerequisite or failure. No other boot
unit or network manager may auto-raise this resource. On shutdown, close
and independently verify first, then stop work and tear down links.
If closure is uncertain, independently bring the resource transit down.

nftables runtime tables do not survive a kernel reboot. Persistence means
a root-owned, versioned, protected closed baseline restored at every boot
before traffic can flow, plus durable epoch/journal and fault history.
Never restore a previous open state, gate element or monotonic timestamp.
After abrupt reboot, new boot/namespace/process identities require recovery
and a higher durable epoch. Missing/corrupt baseline or journal blocks
startup; never auto-initialize a missing existing journal.

## 4. Separate OS processes and enforcer death

Use three separately supervised systemd units: non-root observer, dedicated
namespace enforcer, and a root-owned minimal provisioning/failsafe unit.
The host systemd PID 1 supervises all of them independently of application
health; the enforcer is not a thread or child controlled by the helper.
The observer can fail without disabling closure. Systemd watches enforcer
exit and watchdog timeout; an independently owned stop/failure handler
closes the gate and/or takes the resource transit link down and records a
fault. Restart starts CLOSED only, without inherited authority.

For this design-only phase, the closed rules do not depend on process
liveness: enforcer death leaves default DROP in the kernel. Before any
future active mode, require a fixed nftables set element with kernel timeout
(no permanent grant, no packet-triggered renewal), used by every allowed
path. Proposed upper bound: five seconds from last independently verified
capture, never five seconds from delayed receipt. Refresh only while all
independent checks and owner authorization are valid. Enforcer death or
scheduler stall means no renewal; expired elements must not match packets
even before garbage collection. Verify on the actual target kernel. This
bounds residual access, not an instantaneous-death guarantee. The stop
handler is defense in depth, not the sole enforcement. If timed-gate
semantics or maximum residual exposure cannot be verified/accepted, active
mode stays BLOCKED. Never remove the default DROP table on exit.

## 5. Evidence and watchdog trust

The #64 in-process timer and watch value are advisory only, and a stale
healthy value has no authority. The enforcer trusts a protected supervisor
identity and independent observations from a separate, authenticated OS
observer, not IPC request flags or MockEvidence. Proposed identity:
operator-provisioned supervisor incarnation bound to boot ID and a pinned
pidfd/process start identity; verify peer UID/GID and process identity on a
private local connection. A PID or pathname alone is insufficient.

The observer independently checks the original process/host-lock lifetime,
resource namespace/interface identity, durable journal and the exact bound
epoch via the separate VerifyFull SQLx verifier, using a restricted role
only after separate lab authorization. Prove original lock ownership, not
just database reachability. Bind every observation to installation,
resource, boot, supervisor/process, epoch and consecutive sequence; use
bounded monotonic capture windows, reject future/stale/replayed/gapped
observations, and latch on any missing or uncertain fact. The enforcer also
checks its own kernel namespace/table identity and deadline. No observer
can authorize reopening; an independently verified owner grant is an
additional necessary condition for a future active mode. Database outage
must not prevent quarantine. A DB proof is not kernel isolation proof.

## 6. Privilege boundary, atomic writes and audit

- Provisioner/failsafe: root-owned, minimal fixed per-resource lifecycle
  actions; not a general shell or RPC service, no controller/helper access.
  It provisions the namespace and scoped capability boundary, holds the
  baseline and can independently disconnect the transit link.
- Enforcer: dedicated non-root UID, CAP_NET_ADMIN only in the user
  namespace owning this dedicated network namespace; no initial-user-
  namespace CAP_NET_ADMIN, CAP_SYS_ADMIN, CAP_NET_RAW or namespace-changing
  ability. Do not rely on nftables for per-table access control. Validate
  that this privilege arrangement is supported on the target kernel;
  otherwise stop and redesign, not grant host-wide capability.
- Observer/readback: separate UIDs from enforcer and helper. Observer has
  no firewall mutation privilege; a separate operator-owned readback
  process may need namespace-scoped CAP_NET_ADMIN for netlink dumps, so
  treat it as privileged, restrict its interface and do not give this
  capability to the observer/controller. No arbitrary command execution.
- Protected root-owned non-writable socket directories, separate groups,
  mode 0660 on the observer-enforcer socket, peer credential and incarnation
  validation, bounded fixed messages and no supplied paths/rule text.
  Close-only ingress, if implemented, is a distinct socket with no grant
  or control operations. Owner authorization uses a different protected
  offline/operator channel unavailable to these principals.
- Systemd hardening: no new privileges, capability bounding, protected
  filesystem, no host namespace handles or inherited privileged sockets,
  deny namespace creation/entry after setup, restrict address families to
  required local/netlink communication. Validate effective capability and
  namespace identity before using the socket. No generic nft CLI from IPC.

Create the fixed closed baseline as a single validated netlink transaction.
For future timed operation, update only owned gate elements atomically in
one batch; close removes all gate elements in a single transaction, never
flushes the ruleset or replaces unrelated objects. Verify expected table
structure and generation before mutation and after completion. Only one
writer; serialize against operator/failsafe through a protected lifecycle
protocol, with failsafe closure taking priority. Never accept arbitrary
rule handles or selectors from callers. Audit but do not repair unknown
objects blindly.

A netlink ACK is not proof of effective state. Timeout, partial response,
generation mismatch, cancellation or ambiguous commit means UNKNOWN, latch
fault, stop all renewals and request independent transit-down containment.
Never roll back to a permissive state. Do not release guards or report
closure until independent readback and termination are confirmed. If
containment cannot be confirmed, mark isolation unverified and escalate
through out-of-band management. No retry that could reopen the resource.

Audit boot/baseline verification, supervisor admission/rejection, owner
authorization/rejection, deadline/fault and first cause, close requested,
batch result/uncertainty, independent readback result, containment,
enforcer/observer exit, drain completion and recovery decision. Record
resource/tenant IDs where applicable, epoch, redacted cause, actor,
timestamp, correlation ID and policy digest; no credentials, keys, tokens,
raw proof/challenge or raw packets. Local protected durable log when DB
is unavailable; export redacted events later. Audit failure blocks opening
but never blocks closure.

## 7. Independent readback and disposable lab

Use a separate operator-provisioned process holding the exact pinned
namespace descriptor (not a name lookup); verify boot ID, namespace
device/inode, interface identity and expected policy version before and
after a complete netlink dump. Compare table, hooks, priorities, default
policies, selectors, timed gates, counters and absence of bypass/offload
against the protected baseline. Reject incomplete dumps, concurrent
generation changes, namespace substitution, unexpected chains or links.
No enforcer ACK or cached observer state substitutes for readback.
For recovery also prove resource transit and all prior work are stopped.

Only in a separately approved disposable VM, create synthetic resource
and unrelated namespaces, mock peers and a distinct management path.
Test bidirectional IPv4/IPv6 traffic through input/output/forward, new and
established flows, encrypted and decrypted paths, attempts at alternate
routing, management connectivity and a second tenant's traffic. Closed
state must drop all resource traffic with independent capture/counters
and preserve management and unrelated traffic. For any later approved
timed-gate test, measure last allowed packet vs lease expiry.

Fault matrix: wrong UID/incarnation/epoch/namespace, stale/replayed
observations, DB loss and failover, observer disconnect, enforcer SIGKILL
and stall, systemd failure handler, uncertain netlink response, extra
rule, interface recreation, boot ordering, abrupt reboot, corrupt/missing
journal and failed containment. Measure worst-case residual traffic and
ensure no automatic reopening. Store redacted evidence and have an
independent reviewer sign results. No live device or production network.

## 8. Recovery and activation gates

A fault is latched for the incarnation. Keep the resource quarantined,
stop renewals and drain/terminate the previous helper, controller and any
in-flight operation. Verify termination independently (process incarnation
and resource-specific work), retain host/resource guards until safe.
Require all of: new authenticated supervisor/process identity; strictly
higher committed durable epoch than journal high-water; prior operation
terminated; independent closed-policy readback in the pinned namespace;
explicit owner authorization bound to resource, epoch, policy and intended
operation. Reacquire original fencing authority through the approved
protocol and persist/re-read the journal before any new admission. Burn
uncertain epochs; never reset or reuse. Owner approval is necessary, not
sufficient; all gates must hold concurrently. Recovery may re-establish
closed readiness only in this phase, not open traffic.

Fencing (#59/#61/#63), real independent watchdog/observer, privilege
boundary, boot containment and readback/traffic evidence must be verified
before any activation. A separate owner decision and reviewed
implementation PR are required even if this design is approved.
