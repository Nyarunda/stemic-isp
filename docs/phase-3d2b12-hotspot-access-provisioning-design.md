# Phase 3D.2B.12 — automated hotspot access provisioning (design only)

Status: PROPOSED / ACTIVATION BLOCKED. No implementation, migrations, live
MikroTik or WireGuard work, firewall changes, TLS lab runs, or real payments.
The owner must explicitly approve each of those separately. An approved
design, successful mock, paid order, voucher, scheduler lease or green CI
is not permission to activate access.

## Existing financial boundary

Migration 0020 records hotspot_orders and immutable hotspot_passes, with
one pass per paid order and a deferred check tying payment to the matching
balanced journal entry. Migration 0023 (voucher slice 1, PR #74) makes
order_id nullable and adds nullable voucher_id. The database CHECK
hotspot_passes_one_source requires exactly one source; each source has a
tenant-scoped unique constraint and composite foreign key. The voucher
and paid-order paths converge on the immutable pass, not a payment
provider or a voucher code. The existing portal payment path is mock-only.

For an order-backed pass, verify the committed paid order, matching
journal and pass. For a voucher-backed pass, verify the committed
single-use redeemed voucher, matching batch/plan duration snapshot and
accounting required by the voucher redemption path. Do not require an
order or charge the customer again for a prepaid voucher. Code issuance,
batch approval, agent float, an unredeemed voucher or a code entered into
the browser is not an access entitlement. Any missing, contradictory or
unverified backing fails closed; the existing order-specific deferred
trigger is not a claim that the voucher financial path has identical
database enforcement.

Use (tenant_id, hotspot_pass_id) as the canonical intent idempotency key
and composite FK to isp.hotspot_passes. Store or derive the typed source
(order or voucher) and its ID from that pass, never a browser-supplied
source ID. Do not create one intent per event or one per source type.
A future durable outbox or committed entitlement scanner delivers the
same intent on replay; at-least-once delivery does not mean exactly-once
router effects. Financial transactions never wait on network I/O. Do not
edit applied migrations, change paid/redeemed state to represent
connectivity, or automatically reverse a journal because provisioning
failed.

## Tenant and client binding

Resolve the enabled tenant and site/router/profile mapping from trusted
provisioned portal context, not a browser-supplied IP/MAC/router ID,
phone number, voucher code or redirect URL. Each router belongs to exactly
one tenant; composite tenant FKs, forced RLS and permission checks on
every intent, job, observation, operator action and receipt. Verify the
physical device identity, approved site, profile revision, current
router/trust revision and tenant status. No cross-tenant lookup or route
selection by overlapping private IP. Missing, stale or ambiguous bindings
remain blocked.

Propose a router-issued captive-portal challenge/session identity verified
through the fenced backend, bound to tenant, router, client and short-lived
server-side session. The exact RouterOS captive-portal authentication
mechanism needs a separate security review; do not trust browser-supplied
MAC or IP alone. Never expose router credentials, management addresses,
passwords or private keys in frontend, responses, logs or receipts.
Keep the existing write-only credential rotation form and MFA/audit
requirements; credentials are encrypted through isp-secrets and used
only by the backend. No credential reveal or read endpoint.

## Devices per pass and privacy (proposed initial defaults)

Start with one distinct bound device and at most one simultaneous
session per pass. Snapshot the device limit at entitlement creation;
the first independently authenticated router session binds the device,
and reconnects of the same verified device share the same absolute end
time. Enforce the binding and single-session admission atomically under
the tenant/pass identity, not merely by a RouterOS concurrent-user
setting. Do not let a second device evict the first or inherit access.
No automatic roaming, device transfer, MAC-only authentication or
multi-device sharing in the first implementation. A randomized MAC or
device replacement requires an authenticated, audited support-assisted
rebind with verified termination of the old session; never reset the
activation clock or redeem_by, and never admit two devices during the
transition. If identity or termination is uncertain, deny the rebind.

Use a tenant-scoped, versioned keyed HMAC of the canonical six-byte
router-observed MAC for equality checks, with a separate server-held key;
never use a bare hash, full voucher code or MAC as an access credential.
The MAC is only a secondary device binding alongside the authenticated
session identity. Raw MACs are processed transiently in the trusted
backend/router and are not persisted centrally, returned in customer
APIs or included in audit, SMS or logs. Where the router necessarily
retains MAC/session state, require bounded cleanup and readback during
the later approved lab. Keep the central device pseudonym only while
the entitlement is eligible or active and for a proposed maximum of
30 days after terminal expiry/revocation or abandoned redemption.
Delete it at that deadline (including derivative lookup records),
subject to documented legal hold and backup expiry policy; retain only
non-identifying audit identifiers and required financial records.
The HMAC is still personal data, not anonymization. The one-device
limit and 30-day retention are proposed defaults for owner/privacy
review, not pre-existing policy.

## Proposed data and state (no migration here)

Any implementation migration must be 0027 or later: SMS notices use
0025 and router job recovery reserves 0026. Recheck main and coordinate
with parallel work at implementation time; use the next unused version
at or above 0027, never rewrite applied history.

- hotspot_site_bindings: tenant, site, router composite reference,
  approved hotspot service/profile and revision, enabled state.
- hotspot_access_intents: tenant, unique hotspot_pass_id and composite
  FK to hotspot_passes, typed source derived from the immutable pass,
  router/binding revision, logical managed access ID, duration and
  device-limit snapshots, entitlement timestamp, redeem_by, activation
  state and immutable start/end once confirmed. No secret or raw device
  payload.
- hotspot_access_device_bindings: tenant/pass, pseudonymous device key
  and key version, verified session binding and retention deadline;
  atomically enforce one device and one concurrent session. No raw MAC.
- hotspot_access_attempts: tenant/intent, generation, operation ID,
  redacted result, timestamps, approved epoch reference and revision;
  bounded operational history with append-only audit.
- hotspot_access_observations: latest independent scoped readback,
  capture/expiry, managed object identity, observed deadline, session
  status and completeness. No raw RouterOS reply.

States: awaiting_activation -> blocked/eligible -> provisioning ->
active -> expiring -> expired/revoked. An ambiguous result goes to
uncertain and quarantined, never active. Terminal entitlement and network
states remain distinct. Enforce legal transitions, unique source/idempotency
and managed object keys and immutable duration/deadlines in a separately
reviewed migration. No existing pass mutation or new table in this note.

## Activation clock and redemption window (owner decisions)

Use the same clock rule for both sources: the trusted database-generated
immutable hotspot_passes.created_at recorded in the transaction that
issues the pass (payment settlement or successful voucher redemption).
It becomes authoritative only when that transaction commits; it is not
the timestamp when a worker later discovers the pass. PostgreSQL now()
is transaction-start time, not literal COMMIT time; this conservative
timestamp must not be replaced by a later worker timestamp. Persist
redeem_by = that timestamp + 24 hours exactly once in the entitlement
intent, and enforce it in every first-activation attempt. Backfill
existing passes using their original created_at, never migration time.
A pass already past its deadline cannot be newly activated.

For a voucher, the batch's voucher sale/redemption expiry controls when
the unused code can be redeemed. The separate 24-hour activation window
starts when successful single-use redemption creates the pass, not when
the voucher was generated or sold. For an order, it starts when the paid
order creates the pass. Retries, reconnects, duplicate payment callbacks,
voucher replays, operator rebinds and failed attempts cannot extend it.
Reject first confirmed activation at or after redeem_by. An already
activated pass can reconnect after redeem_by only until its immutable
purchased-service end time. Never confuse the voucher validity window,
the pass activation window and the purchased internet duration.

Purchased time starts at first independently confirmed activation, not
purchase, job dispatch or receipt of an unverified API ACK. Persist
start/end exactly once, with end = start + purchased duration. A new
attempt cannot reset either. A provisioned-but-unconfirmed object must
remain disabled or otherwise incapable of granting traffic. The eventual
protocol must prove a router-local hard deadline and a confirmation
boundary consistent with that clock before enabling access. If the
remote effect can start before reliable confirmation, the protocol
cannot guarantee the owner-selected clock; leave activation BLOCKED
rather than silently substituting purchase time or extending access.
An uncertain activation may require containment, independent readback
and owner-approved support/refund handling. Never use retry to grant
additional time or silently create another pass.

## RouterOS wall-clock expiry without scripts (proposed architecture)

Use the native HotSpot RADIUS Session-Timeout attribute to enforce a
bounded lifetime on each admitted session at the router itself, and a
trusted authorization service to deny reauthentication beyond the
immutable absolute UTC end_at. This is a proposed future RADIUS-based
design, not implemented by the existing three-command API-SSL manager.
MikroTik documents that Session-Timeout overrides the HotSpot profile's
session timeout and that the native HotSpot timeout logs the client out.
See the official [RADIUS documentation](https://help.mikrotik.com/docs/spaces/ROS/pages/328097/RADIUS)
and [HotSpot documentation](https://help.mikrotik.com/docs/spaces/ROS/pages/56459266/HotSpot%20-%20Captive%20portal).

For every login or reconnect, the trusted authorization service verifies
the same tenant/pass, bound device, active entitlement and original
absolute end_at. Return a finite timeout of at most the remaining
wall-clock seconds, rounded down with a conservative, independently
validated bound for clock uncertainty, authorization response age and
admission delay. Deny when the remaining budget is nonpositive, timing
is uncertain or authority cannot be verified. Never return the full
purchased duration again on reconnect. Reject delayed/replayed accepts;
the bound must hold from authorization to actual router admission.
An existing session must time out locally even if the manager, RADIUS
service, database or hub is unavailable. New or resumed sessions must
fail closed if authorization is unavailable. No offline grants, local
fallback credentials, cached MAC/cookie login or bypass for managed
passes that could evade the original deadline. Use a verified protected
RADIUS channel (e.g. RadSec with identity verification), independently
approved and fenced; do not open any real RADIUS or RouterOS connection.

Do not use RouterOS scripts, on-login/on-logout hooks, scheduler scripts,
arbitrary commands, or uptime/traffic counters as the expiry clock.
A static per-session timeout alone would reset on reconnect; limit-uptime
alone measures connected time, not elapsed wall time. The combination of
absolute server-side admission cutoff and router-local remaining-time
session limit is necessary. Reboot must clear old session authority and
require fresh bounded authorization; no persisted cookie or restored
session may extend the deadline. Local expiry must stop traffic, not just
change a displayed state. Expired entitlement remains denied even if
an inactive device-side record has not yet been removed.

The first activation handshake still has an unresolved proof obligation:
a router-local timer must be installed before traffic is granted, and
its initial deadline must agree with the independently confirmed first
activation timestamp. No undocumented atomic behavior or exact clock
agreement is assumed. The approved lab must prove bounded authorization
delay, clock/reboot behavior, cutoff with existing traffic and no
reauthentication bypass. If native mechanisms cannot guarantee these
properties on the intended RouterOS version/license, do not substitute
scripts or cloud cleanup; keep activation BLOCKED and revisit the design.
The eventual protected RADIUS path is additional scope requiring
separate approval, not permission to bypass the independent firewall
and fencing gates for router management.

## Mandatory gates (all must hold concurrently)

1. Owner explicitly authorizes the future implementation, disposable
   verification environment and activation separately; live work stays
   blocked in this PR.
2. Dedicated cloud VPS WireGuard hub with provider console out-of-band;
   exact tenant/resource route and identity, no unfenced direct router
   connection or alternate management path.
3. Verified original process/host/DB lock authority, exact bound epoch
   through independent SQLx verifier, durable journal and a strictly
   monotonic authorized epoch. A scheduler lease alone is not fencing.
4. Independent OS observer/enforcer and verified resource-scoped default
   deny firewall in the correct namespace; boot containment, independent
   effective-rule readback and traffic isolation tests. No controller or
   helper ability to reopen the firewall. Verify all established and new
   traffic paths, loss of observer and enforcer, reboot and stale workers.
5. Approved per-resource kernel-enforced expiring gate and independently
   verified operational authority; process incarnation, live lease,
   exact tenant/router/desired revision and gate proof rechecked before
   every effect. A stale worker must be unable to send further commands.
6. TLS-only RouterOS with approved pin or CA plus identity verification,
   no plaintext, no skip-verify, no fallback. Use narrowly scoped account;
   actual RouterOS permissions must be proven sufficient and bounded.
7. Mock and separately approved lab proof of idempotency, independent
   readback, hard expiry and remote-operation termination, plus owner
   approval of rollback and recovery. No activation if any gate is
   absent, expired, uncertain or unverified.

The current three-command read-only scheduler cannot create access. The
firewall design is not an implemented gate. No actual gate evidence is
asserted by this document.

## Future fulfillment protocol

Create exactly one durable intent after the committed entitlement is
verified. Check redemption window, client/site mapping and all gates.
Take the shared tenant/router claim and current durable epoch under a
short transaction, persist typed desired access and stable logical ID,
then commit before network I/O. Keep credentials and command payloads out
of queue storage. Revalidate gates immediately before each bounded effect.
Use a separately reviewed typed mutation allowlist only (not arbitrary
RouterOS scripts, firewall or administrator commands).

Propose preparing a disabled, explicitly owned hotspot user/session with
exact service profile and local expiry semantics; verify preparation by
independent readback. A future activation handshake must meet the
confirmation/clock requirements above. Confirm actual scope, client
binding, access and hard deadline by independent observation, then
atomically publish active only if the claim, revision, gate, epoch and
entitlement still match. A successful response alone is not proof.
The portal displays pending/blocked/uncertain as not active and offers
support without exposing internal details. A receipt confirms financial
purchase, not activation, until the latter is independently confirmed.

Use bounded per-device serialization, shared eight-slot budget and
tenant fairness; no DB transaction held across transport. Retain stable
logical IDs on retries; reconcile first, never blindly repeat a possibly
completed mutation. Refuse foreign managed objects, concurrent manual
configuration conflicts and duplicate or mismatched ownership.
Separate read observation from desired and applied access state.

## Failure, expiry, rollback and recovery

On timeout, cancellation, lost reply, stale revision, lease/epoch loss,
DB failure or uncertain remote effect, stop dispatch, demand independent
quarantine, and retain uncertainty. Never convert the last good health
observation to a permission. No automatic reopening or permissive rollback.
Independently verify prior work and sessions terminated and quarantine
effective; expiry of a SQL lease is not proof. Restore service only with
new authenticated supervisor incarnation, strictly higher durable epoch,
prior operation terminated, independent quarantine readback and explicit
owner authorization for the exact resource and operation.

Revoke only the exact verified owned object and terminate its matching
sessions. Never delete foreign users/queues or widen access as rollback.
If revocation or readback is uncertain, remain quarantined and escalate.
Paid-but-unfulfilled entitlement stays durable and eligible for separately
approved refund/support under financial policy. Do not silently consume
or reissue value. Record redacted audit of entitlement, claim, approval,
gate loss, command outcome, readback, confirmed clock/deadline, expiry,
revocation, compensation and recovery. No full voucher codes, phone
numbers, credential values, opaque claim tokens or raw replies.

## Test plan (mock only)

Use synthetic orders, mock payment and committed synthetic voucher
redemption, explicit loopback TLS RouterOS simulator, and disposable
database fixtures. Test both nullable source combinations, reject
neither/both, replay each source without duplicate intent, and distinguish
voucher expiry from the immutable 24-hour post-redemption window.
Test concurrent duplicate delivery, cross-tenant source/route spoofing,
wrong profile/revision, stale lease and epoch, all gates missing singly,
wrong pin/CA/name before password, bounded concurrency, lost response,
partial readback, worker suspension/cancellation, wrong owned object,
24-hour redemption boundary, first confirmed activation and immutable
deadline, retry without extension, local expiry while worker absent,
RADIUS authorization outage, late/replayed accept, bounded clock skew,
reconnect immediately before/after expiry, reboot without cached login,
duplicate device admission, randomized MAC and authorized rebind without
clock reset, device-pseudonym expiry/deletion and secret/privacy scans,
stale session termination, failed revocation and financial consistency. Assert zero mutation dispatch while any gate is
blocked. Test receipt versus active-state presentation without real SMS
or payments. Independently review mock evidence; real firewall/TLS/remote
lab testing requires a separate explicit owner decision.

Delivery sequence: review this note; implement entitlement-only intent
tracking in a later approved PR; mock state machine and typed operations
only after separate approval; independently verify fencing/firewall and
local expiry/confirmation semantics in an authorized disposable lab;
then request a separate activation decision. **Real activation remains
BLOCKED.**
