# Phase 3D.2B.4 — migration 0016 applied-state design

Status: **design-only draft for manager approval**. No migration, code,
role grants, live reporting, WireGuard, firewall or router operations in
this PR. Migration 0016 is reserved for the subsequent single implementation
migration; 0017 remains reserved for Phase 6B. Do not edit 0001–0015.
Base reviewed: main 8ecfa3e; existing 0012_router_inventory.sql,
0013_wireguard_peer_intent.sql, 0001/0003 tenant policies, 0006 outbox,
0009 invitations, bootstrap role ownership, and the merged lock and
reconciliation design. Run history is explicitly deferred.

## 1. Semantics and scope

One installation, one gateway. Desired means a peer with revoked_at IS
NULL, an associated router with retired_at IS NULL, and tenant status
exactly 'active'. Paused, closed and pending_owner are not desired.
Suspending an ISP cuts its management eligibility; resumption requires
fresh verification. Desired, observed presence, exact applied configuration,
handshake, reachability, and actual packet authorization are distinct.
A dry-run preview, successful command, handshake or cached status is
never evidence of application. Reporting and path readiness start disabled.

Proposed 0016 adds exactly three tables: desired revision, applied state,
and reporting control. The control singleton is not a run-history table.
No router health, metrics, financial tables, role creation or live workers.

## 2. Desired revision

isp.wireguard_desired_revision:
- singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton)
- revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0)
- updated_at timestamptz NOT NULL DEFAULT clock_timestamp()

Seed one row at 1. No RLS on this internal singleton; REVOKE ALL from
PUBLIC and isp_app. Only migrator-owned trigger/functions manipulate it.
No sequences: ordinary row update revision = revision + 1 with checked
bigint overflow, no wrap or reset. Transaction rollback restores revision.

The authoritative desired predicate is one internal relation (proposed
migrator-owned SECURITY DEFINER query helper, not a public view) joining
wireguard_peers p to routers r on (tenant_id, router_id = r.id) and
tenants t on t.id = p.tenant_id, filtering precisely the three conditions
above. The same helper is used for snapshot and readiness. It returns
internal generation identifiers to trusted functions only; exposed desired
snapshot never returns tenant data or credentials.

### Statement triggers

Separate AFTER INSERT and AFTER UPDATE triggers on isp.wireguard_peers,
FOR EACH STATEMENT, with transition relations NEW TABLE (insert) or OLD
TABLE and NEW TABLE (update). PostgreSQL does not allow UPDATE OF column
lists with transition tables: use AFTER UPDATE and compare old/new
revoked_at with IS DISTINCT FROM joined on immutable (tenant_id,id).
Skip empty statements and unchanged revocation values. Bump once per
effective statement, including inserts conservatively even if a tenant is
inactive. No delete is granted; peer generations and key/IP bindings are
immutable. Guard against future privileged deletion or identity edits by
rejecting them via a trigger (no authorized deletion or mutation of
tenant_id, router_id, id, public_key, tunnel_ip). Administrative migration
maintenance is not a runtime exception.

Existing router_retirement_revokes_peer executes the peer UPDATE inside
the same transaction, so retirement bumps without a second retirement
bump. Retired router restoration is not a supported operation; prohibit
retired_at changing back to NULL, and do not un-revoke a peer. Tenant
status transitions crossing the active/non-active boundary bump once per
statement using separate AFTER UPDATE transition tables on isp.tenants.
Conservative bump even for a tenant with no peers; no lookup race.
Other status changes and name edits do not bump. New tenants without
peers need no bump. Every possible change to the desired predicate is
covered; port, pin and credential changes are not peer configuration
changes and will be independently checked by the future firewall/worker
binding.

### Lock ordering — required correction

0013 allocator takes a row lock BEFORE INSERT, but existing rotation
revokes first and inserts second. Simply adding revision bumps on both
statements would permit rotation to take revision then allocator, while
another insert takes allocator then revision. Revocations also do not
currently take the allocator. Therefore the requested lock order must be
enforced, not just documented.

Proposed BEFORE STATEMENT serialization trigger on peer INSERT and
UPDATE (and tenant status UPDATE and router retirement UPDATE as needed)
takes the existing allocator singleton row FOR UPDATE, before any
revision bump or target row modification in that statement. The existing
BEFORE ROW allocation trigger reuses the same transaction's lock.
Nested retirement->peer update and revoke->insert reuse it too.
This is a lock, not an address allocation: do not change next_offset.
For tenant/router UPDATE, a BEFORE STATEMENT trigger with UPDATE OF
status/retired_at can be used; transition tables are only on separate
AFTER STATEMENT triggers. No extra revision bump on retirement.
This adds a conservative serialization point even for no-op statements;
review contention and exact existing mutator lock order. Existing API
tenant advisory locks are taken before allocator; do not acquire tenant
advisory locks inside these triggers or reporting functions. Lock order
for participating desired writers: tenant advisory (where used), allocator,
target row(s), revision. Existing API rotation does no peer-row FOR UPDATE
before its revoke. Audit all code paths for pre-held target-row locks;
PostgreSQL deadlocks must abort whole transactions, never partially commit.
If review finds a conflicting path, fix that path in the implementation PR
before merge. Do not claim the current schema already enforces this order.

The revision row stays locked through commit, serializing committed
desired writes. Multiple effective statements in one transaction may
advance revision multiple times; intermediate numbers are not externally
visible. No rollback burns a revision, not a promise that readers see
every integer or that rotation increments only once.

### Atomic snapshot

Proposed isp.wireguard_desired_snapshot() returns one bounded JSONB
envelope (revision bigint, peers array of {public_key, tunnel_ip}).
Use one SQL statement under one MVCC snapshot (STABLE SQL SECURITY
DEFINER, fully qualified references), aggregating deterministic key order
and coalescing an empty peer set to [] only after a successful query.
A zero-peer snapshot still contains revision. Encode key canonical
base64 and IP host text; no other peer or tenant fields. Maximum 65,533
peers, fail if the bound is exceeded or singleton missing. No pagination
that combines different snapshots; no silent truncation. Future reader
decodes/validates complete bounded result and records monotonic read
time. No grant to isp_app or lock-only CONNECT role. No live caller in
0016. Separate later current-revision getter, if needed, same restrictions.

## 3. Control singleton

isp.wireguard_reporting_control:
- singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton)
- reporting_enabled boolean NOT NULL DEFAULT false
- current_epoch bigint NOT NULL DEFAULT 0 CHECK (current_epoch >= 0)
- last_observation_sequence bigint NOT NULL DEFAULT 0
  CHECK (last_observation_sequence >= 0)
- updated_at timestamptz NOT NULL DEFAULT clock_timestamp()

Seed disabled, epoch 0 (no active reporting epoch), sequence 0.
No RLS; REVOKE ALL from PUBLIC and isp_app. No executor role, no
new grants. Only separately approved installation DB administrator
(isp_owner in the local bootstrap/CI environment; production actual
administrator identity must be verified) may enable reporting by
controlled operation. Bootstrap creates isp_migrator and isp_app, not
a guaranteed isp_owner role in every environment; do not add or assume
a new named owner role. As table owner isp_migrator and superusers
inherently retain administrative authority; cannot enforce exclusion
of the owner with REVOKE. Document owner/migrator credentials as
operator-only, never application credentials.

Proposed isp.wireguard_begin_epoch() returns bigint, SECURITY DEFINER,
no caller-chosen epoch. Lock control FOR UPDATE; first check enabled,
increment current_epoch with overflow refusal, reset last sequence to 0
atomically. Requires future independent helper fencing and separately
approved grants before use. No automatic enable, epoch bump, reset or
restart path. Epoch invalidates all prior evidence logically, without
rewriting every peer. This is a durable counter, not resource fencing:
a stale process with database access might still request a new epoch if
granted carelessly. Later design must bind issuance to the verified
exclusive holder and independently reject stale operations, including
failover/old-primary cases. 0016 grants no reporting/epoch access to
runtime. Disable invalidates all readiness, even if rows remain.
Re-enable must be paired with fresh epoch, never reuse prior evidence;
operator procedure to perform disable/enable+epoch atomically in a later
reviewed activation increment. No activation script in 0016.

## 4. Per-generation applied state

Add UNIQUE (tenant_id,id,router_id) to isp.wireguard_peers in 0016,
without touching 0013. Existing PK (tenant_id,id) and globally unique
public_key/tunnel_ip remain. Add table isp.wireguard_applied_state:
- tenant_id uuid NOT NULL
- peer_id uuid NOT NULL
- router_id uuid NOT NULL
- PRIMARY KEY (tenant_id,peer_id)
- FOREIGN KEY (tenant_id,peer_id,router_id) REFERENCES
  isp.wireguard_peers(tenant_id,id,router_id), no cascade delete
- epoch bigint NOT NULL CHECK (epoch > 0)
- observation_sequence bigint NOT NULL CHECK (observation_sequence > 0)
- desired_revision bigint NOT NULL CHECK (desired_revision > 0)
- present boolean NOT NULL
- configuration_matches boolean NOT NULL
  CHECK (NOT configuration_matches OR present)
- verified_at timestamptz NOT NULL (database-stamped acceptance time)
- observed_at timestamptz NOT NULL (trusted provider acquisition time)
- CHECK (observed_at <= verified_at)

Index (tenant_id,router_id). No duplicate key/IP stored; derive immutable
identity from the peer FK. Keep row after removal, present=false,
configuration_matches=false. New peer without report has no row, not
applied. Unknown/old/failed evidence is derived from epoch, revision,
freshness and presence; do not create a misleading status enum or
store raw command errors. A revoked peer that remains present is
reportable and queryable; never suppress reports for it. A peer in a
paused/closed tenant may still be observed. Unknown keys counted only,
never persisted. No handshake or reachability fields here.

### Atomic report contract (disabled and ungranted)

Proposed isp.wireguard_record_observation(p_epoch bigint,
p_sequence bigint, p_desired_revision bigint, p_observed_at timestamptz,
p_observed jsonb) returns redacted counts: known_present, known_absent,
unknown_present. Trusted caller supplies a COMPLETE observed snapshot,
not desired peers or tenant/router UUIDs; input each item is canonical
base64 public_key and allowed_ips array of address/prefix strings.
No endpoint, private key, handshake, command output, credentials or
caller-controlled matching boolean. Compute configuration_matches from
actual allowed_ips = exactly the peer's single authorized IPv4 /32.
A malformed, partial or oversized input is rejected atomically, never
treated as empty. A complete empty array is valid only when the trusted
provider actually observed an empty owned interface. Completeness and
freshness are trusted-provider contracts; database cannot independently
prove kernel observation. A separate live executor/fencing review must
establish that authority. No dry-run invocation.

Start by locking control FOR UPDATE, refuse if disabled, epoch !=
current_epoch or <=0, sequence <= last_observation_sequence, or
nonpositive revision. Read revision under lock (FOR SHARE) and reject
future revisions; older revisions remain reportable as evidence, but
not ready. Enforce a bounded age for observed_at relative to a single
database clock sample (proposed <=30 seconds and no future timestamp);
caller clocks must be synchronized. Verify array shape, canonical key
length/nonzero, no duplicate keys, <=65,533 peers, <=64 allowed IPs
per peer, valid address/prefix shape, bounded total payload (proposed
32 MiB). Review memory and PostgreSQL jsonb costs before activation;
failure on bound is safe. Strictly validate unknown keys too. A key
not in peer catalog increments unknown_present; never insert unknown
key. Reject attempts to reference unknown peer identifiers, if a
future API ever adds them; this API takes keys only.

Match on globally unique public_key, not caller-supplied tenant. Record
all known present peers including revoked ones; for complete snapshots
mark known peers absent only where they already have state or are
currently catalogued desired/revoked (proposed all catalogued peers,
bounded by lifetime allocator). Bulk set-based upsert, no row-by-row
round trips. Store exact supplied revision, epoch, sequence, observation
time and DB verification time. Advance global sequence only after all
rows accepted, same transaction. No sequence advancement on rejected
input or rollback. No report about a revoked generation is rejected
merely for revocation; old epochs and non-increasing sequences are
rejected globally. Older revision observation accepted but cannot
produce readiness. Unknown keys only counted; readiness must not
authorize traffic around unknown peers: future executor/firewall must
verify complete clean state and quarantine as required.

Lock order for reporter: control then revision (shared). Never acquire
allocator, tenant advisory locks or lock peer/router rows afterward.
Read catalog rows with MVCC under the revision serialization boundary;
do not write peer intent. Desired writers never need control lock.
Use READ COMMITTED transaction; lock control, then revision before
catalog queries, which see the latest committed snapshot after waits.
Reject or explicitly document/review non-READ-COMMITTED isolation
before allowing writers; no stale-snapshot assumptions. No FK key
changes or deletion in runtime; foreign-key checks need review for
conflicts with peer writers. Tests must prove no lock-order cycle on
rotation/report concurrency. Unknown key observed before a new peer
commits remains unknown in that report; new revision cannot be ready
from stale evidence.

## 5. Path readiness (not actual traffic authorization)

Proposed isp.wireguard_router_path_ready(p_tenant uuid,p_router uuid)
returns boolean STABLE SECURITY DEFINER, no path/address or other
tenant data. Single SQL statement using the same desired predicate,
joining exact generation and the control and revision singletons.
Return false for missing rows, reporting disabled, no active epoch,
no current desired peer, present=false, configuration_matches=false,
epoch mismatch, desired_revision != current revision, or stale timestamp.
Require both observed_at and verified_at within proposed 30s TTL and
not future relative to statement_timestamp(). Require the row sequence
to equal global last_observation_sequence (complete snapshot policy).
Never return NULL. Re-read peer/router/tenant in the same statement,
so revocation, rotation, retirement and suspension invalidate readiness
for a fresh transaction/statement immediately upon commit. An already
running statement or Repeatable Read transaction cannot see a later
commit; worker must use fresh READ COMMITTED transaction before dialing.
Database readiness cannot revoke sockets or provide kernel fencing.

Strict global revision equality conservatively invalidates other
tenants' readiness on any desired mutation until next fresh report.
This trades availability for safety and simplicity; measure before
live activation. TTL 30s is proposed, not yet approved operational SLA.
Future worker must separately validate exact endpoint, port, pin,
credential revision and firewall generation; no dial authorization from
this boolean alone. Keep API applied:false unchanged in 0016. No
Router Manager/monitoring caller wired yet.

## 6. Privilege and forced RLS

All new SECURITY DEFINER functions owned by isp_migrator; pinned
search_path = pg_catalog, isp, fully qualified objects and no dynamic
SQL or caller-controlled identifiers. Consider explicitly placing
pg_temp last as additional defense; qualified names avoid temp shadow.
REVOKE ALL ON FUNCTION (exact signature) FROM PUBLIC, isp_app; no
EXECUTE grant to isp_app or CONNECT-only lock role. Trigger invocation
does not require runtime direct EXECUTE grant. No new role or lab
credentials in migration. Only future reviewed reporting role gains
narrow EXECUTE; future manager/monitoring reader grants separate.
Operational owner may manage control only under separate approval.

Forced RLS on applied_state:
- SELECT TO isp_app USING (tenant_id = isp.current_tenant_id()) only.
  Application routes must enforce routers.read before returning records;
  RLS itself follows existing tenant-context model, not per-user
  permission enforcement. No cross-tenant platform/system-worker
  bypass for isp_app. GRANT SELECT only, no INSERT/UPDATE/DELETE.
- SELECT TO isp_migrator USING (isp.is_system_worker()) for definer
  reads; INSERT and UPDATE TO isp_migrator with worker predicate in
  USING/WITH CHECK as applicable. No delete policy/grant in runtime.
  Definer functions establish worker context via function-scoped
  SET app.system_worker = 'on' (restored on exit); callers cannot gain
  owner-role policy simply by setting the GUC. Check exact syntax
  and nested behavior with PostgreSQL. Singleton tables not forced RLS.

Important existing-schema correction: 0012 routers and 0013 peers have
FORCE RLS and only isp_app policies. tenants is also FORCE RLS, with
narrow existing migrator invitation policies. Migrator-owned definer
queries would otherwise see no global desired rows. Add explicit
SELECT policies TO isp_migrator USING (isp.is_system_worker()) on
peers, routers and tenants in 0016, not changes to old migration files.
No broad UPDATE policies and no grants to isp_app. The global helper
and reporter use function-local worker setting; current_user is
isp_migrator in definer context. Existing invitation-specific policies
remain intact. is_system_worker reads a GUC, not a privilege boundary
by itself; role-specific policy plus revoked EXECUTE is essential.
Review whether any pre-existing definer that sets worker context
could expose these new read policies; audit before merge.
Avoid accidental inheritance from PUBLIC/default grants; inspect
effective ACLs. Existing tenant runtime and platform status workflows
must remain functional.

## 7. Upgrade and performance

Single transactional migrations/0016_network_applied_state.sql, one
schema_version row 16. Existing peer catalog and allocator preserved;
applied state empty, two singleton seed rows only. No historical
backfill or run history. Unique index built on bounded peer catalog;
DDL can still acquire table locks, so plan a maintenance window for
production upgrade separately. Set EXPECTED_SCHEMA_VERSION to 16
where used; update CI upgrade label "applies 3-16" and max(version)
assertion, migration checks and any schema-version fixtures discovered.
Test clean install, existing version 15 data, Phase 1A upgrade,
idempotent migration runner and rollback. 0017 stays reserved.

One complete report may touch up to 65,533 peer rows. This is a
bounded correctness-first proposal, not a measured write budget.
Use set-based statements, avoid unnecessary index churn; later measure
WAL/CPU/latency at expected fleet sizes and decide cadence/delta storage
before activation. Never reduce completeness to save resources without
new review. Run-history retention/partitioning deferred. No new external
dependencies or network binaries in migration PR.

## 8. Required implementation tests

All tests run only on disposable CI databases; no real router/kernel.
Exercise SQL functions with isolated admin test fixtures; temporary
enable/grants for tests must be scoped/rolled back or use throwaway DB,
not shipped as production grants.

1. Initial revision 1, disabled control epoch/sequence 0, empty applied.
2. Multi-row insert/UPDATE bumps once, zero-row/no-op does not;
   rotation revoke+insert may bump twice; rollback restores counter.
3. Retirement trigger, active->paused/closed and nonactive->active
   bump; name edits do not. Inactive peers excluded from snapshot.
4. Concurrent registration, rotation, revoke, retirement, status change
   and report; allocator-before-revision enforced, no deadlock in
   supported paths, no partial commits; snapshot revision matches peers.
5. Empty snapshot carries revision; bounded complete ordered output;
   no tenant/credentials returned. Definer RLS reads across tenants only
   when invoked by approved test role.
6. Cross-tenant mismatched peer/router FK rejected; immutable generation
   identity and revocation enforced. isp_app sees own rows only, cannot
   write singleton/applied rows or execute internal functions even
   after setting app.system_worker=on. Test PUBLIC and lock-only role.
7. Disabled epoch/report refuse; epoch issuance and reporting sequence
   atomic; old epoch, duplicate/backward sequence, future revision,
   malformed/partial/oversized observation rejected with no state change.
8. Revoked peer reported present retained; complete absence becomes
   present=false; unknown key counted, not stored; drifted allowed IPs
   present but configuration_matches=false. Old revision report accepted
   as evidence but not ready.
9. Readiness true only in isolated enabled fixture for exact live peer,
   current epoch/revision/sequence and fresh matching observation.
   Revocation, rotation, retirement, suspension, disabled control,
   stale observation or epoch immediately false for new statement.
   No dry-run or API path can claim applied.
10. Old and new epoch concurrency, replay and atomic rollback; verify
    no runtime role may mint epochs. Real helper fencing is separate.
11. Existing CI jobs plus both PostgreSQL 16/17 lock lab jobs green
    (seven total). Dependency and real agent TLS checks remain separate.

## 9. Explicit follow-ups and manager decisions

- Approve allocator serialization trigger and lock order correction
  (rotation revokes before allocating), including tenant/retirement
  statement lock coverage and FK interactions. This is the most important
  implementation decision to validate against actual callers.
- Approve one complete JSONB snapshot/report contract, per-generation
  presence + exact-match semantics, and bounded 32 MiB report with
  proposed 30s observation/readiness TTL. Validate payload and
  performance limits before real reporting.
- Approve strict global-revision readiness (conservative invalidation),
  epoch 0 disabled baseline, and no new grants until fencing.
- Confirm role-specific migrator SELECT policies required by existing
  forced RLS, and clarify installation administrator vs table owner
  (no guaranteed isp_owner role outside local/CI).
- Fix #40 provider freshness and shared allowed-IP constant before any
  live source is wired; post-mutation verification still outstanding.
- Fencing design, firewall independent quarantine/conntrack, real
  SQLx TLS and host guard lab, dependency cargo deny, worker and health
  tables, and run-history retention are all later work.

No schema code until manager approves this full proposal. No live
activation authorized by design approval or migration merge.
