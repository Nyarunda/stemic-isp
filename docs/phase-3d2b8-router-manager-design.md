# Phase 3D.2B.8 — Router Manager design

Status: proposed, documentation only. No implementation, schema change,
live RouterOS connection, payment or production action. Actual router
activation is BLOCKED until real fencing and firewall quarantine are
independently verified and the owner separately authorizes activation.

## 1. Tenant-scoped device identity and authorization

Reuse isp.routers from 0012, not a parallel inventory. Its primary key
is (tenant_id, id), with a tenant-scoped secret FK, revision, retirement
and forced RLS. A registered router belongs to exactly one ISP tenant;
tenant_id is immutable. All new records and lookups use the composite
tenant/router identity, never a router ID, name, IP or fingerprint alone.
Overlapping private addresses across tenants are expected; the network
path must be selected by trusted tenant/resource binding, not IP alone.

Registration is metadata only. Use operator-verified enrollment and
exclusive assignment of physical device identity (installation-scoped
registry of verified device identity, not a claim from a request).
A pin alone is not proof of unique hardware identity; shared certificates
and duplicate identities require manual review. A proposed protected
assignment registry may enforce global uniqueness on an independently
verified device identity, without exposing cross-tenant rows or ownership
details. No normal API or worker cross-tenant device lookup; a duplicate
assignment returns a generic conflict. Reassignment is explicit offline
retirement, drain and new enrollment with new credentials/identity
binding; never update tenant_id or silently transfer ownership.

Existing routers.read/manage/credentials permissions and MFA checks are
a starting point. Propose distinct inventory/health, intent authoring,
approval and execution permissions. Force RLS on every tenant-scoped
table; use tenant-bound transactions, composite FKs, explicit tenant
filters and minimal grants. No BYPASSRLS, global unfiltered router
scheduler query or user-supplied tenant context. A trusted dispatcher
may enumerate authorized tenant IDs only and allocate bounded work;
the worker opens a fresh tenant context per job and reloads the router,
its revision and authorization. A missing/retired/mismatched row fails
closed, including on retry. Public portal callers never select a router.

## 2. Credential handling and transport

Use isp-secrets and the existing tenant DEK/KEK envelope scheme:
AES-256-GCM with associated data binding tenant, secret identity and name.
Reuse the tenant-scoped router credential reference; only a narrowly
authorized worker may retrieve/decrypt the specific credential, in memory
for the authenticated connection, with redacted types and best-effort
zeroization. No raw secret or ciphertext in job payloads, browser state,
API responses, logs, traces, metrics, crash dumps or audit events.
Endpoint/trust/credential revision changes invalidate cached connections,
proofs and queued jobs; require explicit approval and rotation, not
silent redirection. Never retry bad authentication indefinitely.

Important existing-code gap: routes/routers.rs currently accepts a
password in registration and credential-rotation API request bodies.
That does not satisfy this phase's stricter requirement that credentials
never traverse the application API or frontend. Before Router Manager
activation, replace/disable those credential-input paths through a
separate reviewed change. Proposed provisioning is a protected operator
credential-import process on the trusted backend host, using isp-secrets
directly with a scoped provisioning identity; application API receives
only non-secret metadata and an opaque provisioned reference. No new
secret transport endpoint, credential echo or browser credential form.
The exact provisioning ceremony requires review; no credential migration
or endpoint change in this PR.

Use backend/routeros's native API-SSL transport (normally 8729).
Require either exact approved pinned certificate or verified CA chain
with expected server identity/hostname or IP SAN and validity checks.
Pin trust must also have an explicit certificate validity policy;
review current implementation against this requirement. Enroll pins via
independent operator verification, never trust-on-first-use from the
connection. Pin/CA rotation is explicit, revision-bound, audited and
requires fresh verification. Fail before sending credentials on any
TLS error. The library has an insecure_plaintext constructor; Router
Manager must not expose or invoke it, including on retry/fallback.
No plaintext API, skip-verify or downgrade. Initial manager uses only
binary API-SSL; REST fallback is excluded until separately reviewed.
Only approved tenant-scoped fenced routes and destinations are permitted.
No arbitrary host, port override, URL or raw RouterOS command supplied
by a portal request. Mock tests use verified test TLS and synthetic
credentials; no live endpoints.

## 3. Desired state, observed state and reconciliation

Database is authoritative for desired intent, not proof of actual
RouterOS state. Store immutable versioned desired revisions, typed
resource keys and stable operation IDs; keep separately timestamped
observations with router/trust revision, freshness, completeness and
redacted errors. A successful API reply is not an applied-state proof.
Unknown/stale/incomplete observations never authorize a mutation.

Proposed loop:
1. Claim a bounded job in its tenant context, check router enrollment,
   retirement, revision, operation permission and independent gates.
2. Acquire a single per-device reconciliation lease (one mutation in
   flight, across worker replicas); observe a complete bounded snapshot
   of only managed objects over verified TLS.
3. Compare desired revision with observed managed-object state; generate
   a typed deterministic diff. Reject foreign objects, ambiguous ownership,
   stale revisions or unsupported capabilities. No bulk delete/adoption.
4. For future approved mutations, persist intent and operation identity
   before sending; verify current fencing and firewall authority immediately
   before each effect. Apply one bounded step, then independently observe
   actual state and compare to the exact intended revision. Mark applied
   only after confirmation and still-valid authority.
5. On timeout/disconnect/ambiguous reply, mark uncertain, stop mutation
   and reconcile by fresh observation after authorized recovery; never
   blindly replay a possibly completed operation. No transaction spans
   network I/O. Outbox delivery is at-least-once, not exactly-once effects.

Stable managed object identifiers are server-generated, tenant/router/
resource-bound and never derived from phone numbers or user-controlled
RouterOS text. Repeated intents with the same idempotency identity and
payload return the same logical operation; changed payload conflicts.
If RouterOS lacks an atomic compare-and-set, use single-writer ownership
and exact readback, treat external concurrent changes as conflicts,
and do not claim remote atomicity. Database leases alone do not fence
a remote router; activation must prove that an obsolete worker cannot
continue sending traffic or leave unbounded remote work.

Proposed initial resource budgets (subject to load tests and owner
review, not enabled): one job per device; one active job per tenant by
default; eight global connections/jobs, bounded FIFO per tenant (e.g.
100 pending jobs) and fair round-robin tenant dispatch with per-tenant
rate limits. Deduplicate/coalesce health and superseded observation jobs;
never discard a durable paid entitlement because the queue is full.
Backpressure returns an explicit status or durable deferred intent.
Bound response bytes, rows, pagination and total job time; fail on
oversized/partial reads. Starting limits: TCP/TLS/login within five
seconds total, individual operation five seconds, whole reconciliation
30 seconds; jittered exponential retry capped at five minutes for
transient read failures, credentials/trust/ownership faults require
operator action. All limits measured using monotonic time; no detached
unbounded tasks, polling storm or unbounded connection cache. Keep
bounded per-tenant metrics and fair scheduling across failures.

## 4. Operation catalogue, rollback and audit

All network operations remain mock-only until explicitly approved.
Read-only implementation is first; mutation is a separate later gate.

| Operation | Scope and confirmation | Rollback / failure |
| --- | --- | --- |
| Register/retire inventory (DB only) | Existing inventory permission and revision; no dial | Transaction rollback before commit; retirement drains jobs, never automatically deletes router objects |
| Read inventory/capabilities | Read model, version, supported packages, managed interfaces; complete bounded snapshot | No remote change; discard failed snapshot, retain prior as stale |
| Read health | Read uptime, CPU/memory and bounded status counters | No remote change; record redacted failure/backoff, no fabricated healthy result |
| Create/update managed hotspot user or session (later) | Exact managed ID, plan, immutable pass expiry; read back scope and time limit | Revoke only verified owned access if safe; ambiguous outcome requires quarantine and independent recovery, not blind delete |
| Expire/revoke managed hotspot access (later) | Disable/remove owned access and terminate matching owned sessions; verify no continuing access | Never restore expired access as rollback; remain denied on uncertainty |
| Create/update managed queue (later) | Exact owned queue/limits and revision, no unrelated queues | Restore last verified safe owned configuration only under renewed authorization; otherwise quarantine and manual recovery |
| Remove managed queue (later) | Confirm managed identity, dependencies and approved replacement/default policy | Do not remove a restriction if it widens access; safe prior state only, otherwise quarantine |

No arbitrary terminal commands, scripts, firewall edits, administrator
accounts, firmware upgrades or network-wide configuration in scope.
Separate least-privilege RouterOS read and future scoped write accounts;
validate actual RouterOS permission granularity. If it cannot bound the
effect, do not activate that operation.

Audit registration, retirement, credential/trust rotation (reference
only), poll outcome, desired revision, approval/rejection, dispatch,
uncertain outcome, readback, compensation, expiry/revocation and gate
loss. Record tenant/router ID, operation/correlation ID, actor/worker,
revision, timestamps, redacted result and safe diff metadata. No secrets,
tokens, keys, raw RouterOS replies, payment references or phone numbers.
Audit failure prevents new mutation; closure/revocation must not depend
on audit availability. Append-only audit and bounded retention for
non-authoritative health observations.

## 5. Proposed data model (no migration in this PR)

Verified main contains migrations 0001–0020, with 0012 router inventory and
0020 hotspot portal. Reuse the existing tenant, secrets, router, outbox
and audit structures; review schema ownership and current numbering
again before implementation. Any new migration is 0021 or later; never
edit an applied migration. The following names/fields are proposals,
not actual SQL or grants.

| Entity | Key and proposed fields |
| --- | --- |
| Existing routers | (tenant_id,id), credential_name, endpoint, trust revision, retirement; extend trust/assignment references only if necessary |
| Protected device assignments | Verified physical identity, tenant/router composite reference, enrollment state, retired history; exclusive active assignment, privileged offline provisioning only |
| router_desired_revisions | (tenant_id,router_id,revision), typed desired managed objects, digest, author, approval state, timestamp |
| router_observations | (tenant_id,router_id,observation_id), router/trust revision, captured_at, completeness, redacted health/managed state, expiry |
| router_jobs | (tenant_id,id), router_id, desired revision, typed operation, idempotency key, payload digest, state, attempt, retry_at, lease owner/deadline, correlation ID |
| router_managed_objects | (tenant_id,router_id,kind,logical_id), verified remote identity, last applied revision, ownership status |
| hotspot_router_bindings | (tenant_id,site/binding_id), router_id, approved hotspot service/profile mapping, revision, enabled state; explicit deterministic site mapping |
| hotspot_access_intents | (tenant_id,pass_id), router_id, binding revision, stable logical ID, approved duration/deadline, desired access, observed status, operation reference |

Each tenant child references its parent through a composite tenant key.
Use forced RLS, tenant-scoped unique idempotency constraints, allowed
state transitions, revision checks, append-only desired history and
audit, and restricted worker grants. Index due jobs by tenant/status/
retry_at and observations by tenant/router/time; bound retention and
queue growth. Protected assignment registry is an explicit operator
exception, not a normal API lookup. No secrets in these tables except
existing encrypted storage; use references only. Do not change the
immutable pass or financial journal to track mutable network state.

## 6. Hotspot portal integration — activation BLOCKED

Migration 0020 already records hotspot_orders (pending/paid) and
hotspot_passes (one immutable awaiting_activation intent per order).
Paid order commit requires its matching financial journal entry and
pass. Current portal mock payment is not production payment and never
contacts a router. Do not weaken those constraints or change paid status
to represent connectivity. Use a separate access-intent state machine.

Proposed future flow, after separate approvals:
- A visitor uses the tenant's enabled portal and chooses a timed pass.
  Resolve site/router mapping from a trusted provisioned portal context,
  not a browser-supplied MAC, IP, router ID or phone as identity.
  An ambiguous or missing mapping leaves fulfillment blocked.
- Only after committed, independently verified payment and journal/pass
  creation, derive one access intent keyed by (tenant_id,pass_id).
  Use durable outbox or idempotent scan of committed intents, in tenant
  context. Mock payment can create mock intents only; real payment
  provenance must be distinguishable before live fulfillment.
- Validate tenant, order/pass relationship, authorized site/router,
  profile and duration snapshot, and current router/binding revision.
  Propose a server-generated non-secret logical access ID and secure
  client/session binding. The browser must never get router credentials
  or raw access keys/tokens; the specific captive-portal authentication
  and secure client binding mechanism needs its own reviewed design.
- Define time policy explicitly: proposed paid duration starts at first
  authorized, independently confirmed activation, with a separately
  approved maximum redemption window. Persist the deadline once; retries
  never extend it. For uncertain first activation, reserve a conservative
  start/deadline before dispatch and never reset it to grant extra time.
  Router must enforce a hard time limit locally even if the manager dies;
  prove semantics for user/session expiry and existing sessions. If no
  reliable local expiry, do not activate.
- Require independently verified real firewall and fencing, separate
  owner approval, authorized router/account, current epoch/lease, and
  verified TLS before any creation/enable operation. Read back actual
  access and deadline; only then show confirmed access. Pending, blocked,
  uncertain, expired or revoked states must not be presented as active.
- Expiry/revocation disables the exact owned access and terminates its
  sessions; verify readback. Duplicate deliveries do not create extra
  users or extend time. Failed or blocked fulfillment remains a durable
  entitlement and is escalated for approved support/refund handling;
  never reverse a financial posting automatically from network failure.

Activation is BLOCKED for all real hotspot users, sessions and queues,
including paid orders, until the firewall gate in phase 3D.2B.7 is
independently verified, fencing is verified and the owner separately
approves. A green CI run, mock payment, approved design or healthy
watchdog does not lift the gate.

## 7. Mock-only test and review plan

Use existing in-process mock RouterOS or a disposable loopback TLS
simulator with synthetic identities and credentials. No real MikroTik,
production connection, real payment or live firewall. Test in isolated
disposable DB/test fixtures as separately approved; no migration here.

- Tenant isolation: forced RLS for every new entity, cross-tenant FKs,
  duplicate router IDs/endpoints in different tenants, malicious tenant
  context, secret substitution, retirement/reassignment and generic
  duplicate device conflict.
- Transport: valid pinned/CA mock, wrong pin/CA/name, expired cert,
  rotation, malformed TLS and rejected auth; mock proves no password
  sent before validation and no plaintext fallback. Capture logs/API
  fixtures and assert no secret or token disclosure.
- Read-only inventory and health: supported/unsupported capabilities,
  truncated/oversized replies, timeouts, stale snapshot, concurrent
  requests and no mutation command on read-only path.
- Reconciliation: repeat same desired revision and job, changed payload,
  foreign objects, stale revision, partial apply, lost ACK, disconnect,
  external drift, cancellation, lease/epoch loss and readback mismatch.
  Assert no blind replay, no false applied state, no automatic reopen.
- Fairness/load: simulated large tenant backlog and slow routers; verify
  bounded jobs/bytes/connections, per-device serialization, fair progress,
  backoff/jitter and bounded memory/CPU. Measure before tuning.
- Hotspot: use mock paid orders/passes, concurrent duplicate delivery,
  wrong tenant/site, immutable payment/pass records, blocked gates,
  expired/revoked pass, uncertain first activation, retry without expiry
  extension, local expiry while manager unavailable, audit and safe
  compensation. Assert zero real dispatch while gates are blocked.

Review acceptance: owner approves architecture, credential ingestion
replacement, identity/route binding, RLS/roles, bounded scheduler and
captive-portal session/expiry design; then separate implementation PRs.
Firewall/fencing evidence and explicit activation authorization remain
mandatory. This design PR authorizes neither code nor deployment.
