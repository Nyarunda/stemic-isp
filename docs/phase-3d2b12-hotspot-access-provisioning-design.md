# Phase 3D.2B.12 — automated hotspot access provisioning (design only)

Status: PROPOSED / ACTIVATION BLOCKED. No implementation, migrations, live
MikroTik or WireGuard work, firewall changes, TLS lab runs, or real payments.
The owner must explicitly approve each of those separately. An approved
design, successful mock, paid order, voucher, scheduler lease or green CI
is not permission to activate access.

## Existing financial boundary

Migration 0020 records hotspot_orders and immutable hotspot_passes, with
one pass per paid order and a deferred check tying payment to the matching
balanced journal entry. A pass remains an entitlement, never evidence of
router access. The existing portal payment path is mock-only. Agent
vouchers (design PR #73) are a separate financial lane; do not assume their
schema or accounting policy is approved. A future redeemed voucher may
produce an equivalent entitlement only through its committed, single-use
redemption and verified accounting transaction. Never create access from
a code string, browser claim, unconfirmed payment or duplicate webhook.

The entitlement source is immutable and uniquely bound to tenant and
source ID. Future durable outbox or committed entitlement scanner delivers
an idempotent intent; at-least-once delivery does not mean exactly-once
router effects. Financial transactions never wait on network I/O. Do not
edit applied migrations, change paid status to represent connectivity,
or automatically reverse a journal because provisioning failed.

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

## Proposed data and state (no migration here)

Future schema number must be coordinated with the voucher and scheduler
lanes; use the next unapplied number, never rewrite history.

- hotspot_site_bindings: tenant, site, router composite reference,
  approved hotspot service/profile and revision, enabled state.
- hotspot_access_intents: tenant, unique entitlement source and source ID,
  router/binding revision, logical managed access ID, duration snapshot,
  entitlement_committed_at, redeem_by, activation state and immutable
  start/end once confirmed. No secret or raw device payload.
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

Persist redeem_by once at committed entitlement time plus 24 hours,
using trusted UTC database time; retries, reconnects, duplicate payment
callbacks and voucher redeliveries never extend it. Reject activation
at or after the deadline. This 24-hour window is distinct from a voucher's
sale/expiry policy and the purchased internet duration.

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

Local enforcement must expire both the managed user and any existing
sessions even if manager, database or hub is down; verify deadline
semantics and reboot behavior in a disposable mock/lab before approval.
No timeout dependent solely on a periodic cloud job. Deny after expiry,
and do not restore expired access as compensation.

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

Use synthetic orders, mock payment and future mock voucher redemption,
explicit loopback TLS RouterOS simulator, and disposable database fixtures.
Test concurrent duplicate delivery, cross-tenant source/route spoofing,
wrong profile/revision, stale lease and epoch, all gates missing singly,
wrong pin/CA/name before password, bounded concurrency, lost response,
partial readback, worker suspension/cancellation, wrong owned object,
24-hour redemption boundary, first confirmed activation and immutable
deadline, retry without extension, local expiry while worker absent,
reboot semantics, stale session termination, failed revocation and
financial consistency. Assert zero mutation dispatch while any gate is
blocked. Test receipt versus active-state presentation without real SMS
or payments. Independently review mock evidence; real firewall/TLS/remote
lab testing requires a separate explicit owner decision.

Delivery sequence: review this note; implement entitlement-only intent
tracking in a later approved PR; mock state machine and typed operations
only after separate approval; independently verify fencing/firewall and
local expiry/confirmation semantics in an authorized disposable lab;
then request a separate activation decision. **Real activation remains
BLOCKED.**
