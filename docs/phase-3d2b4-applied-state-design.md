# Phase 3D.2B.4 — migration 0016 applied-state design

Status: **revised design-only draft for manager re-review**. No migration, code,
role grants, live reporting, WireGuard, firewall or router operations in
this PR. Migration 0016 is reserved for the subsequent single implementation
migration; 0017 remains reserved for Phase 6B. Do not edit 0001–0015.
Base reviewed: main 8ecfa3e; existing 0012_router_inventory.sql,
0013_wireguard_peer_intent.sql, 0001/0003 tenant policies, 0006 outbox,
0009 invitations, 0004 audit, bootstrap role ownership, and the merged lock and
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

### Lock ordering — approved with narrow triggers

0013 allocator takes a row lock BEFORE INSERT, but existing rotation
revokes first and inserts second. Simply adding revision bumps on both
statements would permit rotation to take revision then allocator, while
another insert takes allocator then revision. Revocations also do not
currently take the allocator. Therefore the requested lock order must be
enforced, not just documented.

BEFORE STATEMENT serialization triggers on peer INSERT and UPDATE,
tenant UPDATE OF status, and router UPDATE OF retired_at take the
existing allocator singleton row FOR UPDATE before any revision bump
or target row modification in that statement. The tenant and router
BEFORE triggers MUST be column-specific, not generic UPDATE triggers.
The existing BEFORE ROW allocation trigger reuses the same transaction's
lock. Nested retirement->peer update and revoke->insert reuse it too.
This is a lock, not an address allocation: do not change next_offset.
Transition tables remain on separate AFTER STATEMENT triggers, without
column lists; those triggers compare old/new values and only bump on
effective changes. No extra revision bump on retirement.
A statement targeting status or retired_at may conservatively lock the
allocator even when no value changes. An ordinary metadata edit not
targeting these columns must not take that lock. Inspect actual API
UPDATE SET lists too: if they unnecessarily include retired_at or
status, separate ordinary edits from lifecycle edits so the normal API
path does not serialize on the allocator. Existing API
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
- epoch_issued boolean NOT NULL DEFAULT false
- last_observation_sequence bigint NOT NULL DEFAULT 0
  CHECK (last_observation_sequence >= 0)
- reported_revision bigint NULL CHECK (reported_revision > 0)
- observed_at timestamptz NULL (latest complete report's acquisition time)
- verified_at timestamptz NULL (latest complete report's DB acceptance time)
- updated_at timestamptz NOT NULL DEFAULT clock_timestamp()

Seed disabled, epoch 0, epoch_issued false, sequence 0, and NULL reported_revision,
observed_at, verified_at. Constraints require that a zero sequence has
all three report fields NULL; a positive sequence requires positive
epoch, all three non-NULL and observed_at <= verified_at. No partial
report metadata. These are report-wide facts, not per-peer columns.
No RLS; REVOKE ALL from PUBLIC and isp_app. No executor role, no
new runtime function grants. Only separately approved installation DB
administrator (isp_owner in local/CI; production identity must be
verified) may change reporting_enabled by controlled operation.
Bootstrap does not guarantee isp_owner in every environment. Table
owner isp_migrator and superusers inherently retain administrative
authority; REVOKE cannot remove owner power. Keep their credentials
operator-only, never application credentials.

Proposed isp.wireguard_begin_epoch() returns bigint, SECURITY DEFINER,
no caller-chosen epoch. Lock control FOR UPDATE; first check enabled,
increment current_epoch with overflow refusal, set epoch_issued=true,
reset sequence to 0
and clear all three report metadata fields atomically. Requires future
independent helper fencing and separately approved grants before use.
No automatic enable, epoch bump, reset or restart path. Epoch
invalidates all prior evidence logically. First complete report in a
new epoch must refresh every catalogued peer row, even unchanged ones.
This is a durable counter, not resource fencing. Later design must
bind issuance to verified exclusive holder and independently reject
stale operations, including failover/old-primary cases. 0016 grants
no reporting/epoch access to runtime. Disable invalidates all readiness
even if rows remain. Enabling or disabling alone does not increment
epoch, and always leaves epoch_issued=false; old report metadata may
remain for diagnostics but is not usable. Only begin_epoch issues a
usable epoch, advancing the counter and clearing metadata/sequence.
Reports and readiness require enabled AND epoch_issued AND positive
epoch. No activation script in 0016. Future operator grants must be
column-limited to reporting_enabled, never epoch fields; only the
reviewed issuance function may be granted to the fenced holder.
The trusted schema owner can still deliberately alter DML/DDL; SQL
cannot distinguish a malicious owner from its own definer function.

### Control integrity and audit

Two separate migrator-owned SECURITY DEFINER trigger functions,
fully qualified references, pinned search_path = pg_catalog, isp,
EXECUTE revoked from PUBLIC and isp_app:

1. BEFORE UPDATE row guard refuses any decrease in current_epoch,
   refuses sequence decrease/reset within the same epoch, enforces
   epoch increment (exactly +1) with sequence zero and NULL report
   metadata, enabled and epoch_issued=true. Enable/disable transitions
   must preserve epoch and report metadata and clear epoch_issued;
   reject issuing an epoch in the same update as an enable transition.
   Refuse epoch_issued becoming true without epoch advance. Require
   issued implies enabled and positive epoch. Enforce epoch 0/no
   report consistency and forbid changing the
   singleton identity. Reject deletion/truncation using separate
   existing reject_mutation-style triggers; no normal reset path.
2. AFTER UPDATE row audit fires ONLY when reporting_enabled or
   current_epoch changes (IS DISTINCT FROM). Insert
   one platform-level isp.audit_log row in the same transaction.
   Use tenant_id NULL, actor_user_id NULL, acting_as_platform true,
   action 'wireguard.control_changed', outcome 'success',
   target_type 'wireguard_reporting_control', target_id 'singleton',
   details containing session_user (database login, not current_user)
   and old/new reporting_enabled, current_epoch, epoch_issued,
   last_observation_sequence, reported_revision, observed_at,
   verified_at. No keys, IPs, credentials or arbitrary caller text.
   Existing 0004 audit_insert_migrator policy permits the definer
   insert even with forced RLS; no new audit grants. A failed audit
   insert aborts the control update, and rollback removes both.
   No-op updates do not emit audit. Initial seed is disabled, not
   an activation event. No audit on normal accepted reports, including
   sequence advancement: immutable audit_log must not grow every
   cycle. Rejected reports belong in redacted operational logs.

The guards apply to ordinary owner DML too, but the schema owner or
superuser can disable triggers/alter schema; no claim of tamper-proof
audit against a malicious administrator. Rejected updates cannot
durably audit their own rollback in the same transaction; operator
logs are separate. Readiness always false when disabled or before a
first report.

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
- present boolean NOT NULL
- configuration_matches boolean NOT NULL
  CHECK (NOT configuration_matches OR present)
- changed_at timestamptz NOT NULL (DB-stamped row change time,
  including epoch refresh)

Index (tenant_id,router_id). No per-peer observation sequence,
desired revision, observed_at or verified_at: those live solely on
control. No duplicate key/IP stored; derive immutable identity from
the peer FK. Keep row after removal, present=false,
configuration_matches=false. New peer without report has no row, not
applied. Unknown/old evidence derived from control metadata and row
epoch/state; no misleading status enum or raw command errors.
A revoked peer still present is reportable and queryable. A peer in
a paused/closed tenant may still be observed. Unknown keys counted
only, never stored. No handshake or reachability fields.

### Atomic report contract (disabled and ungranted)

Proposed isp.wireguard_record_observation(p_epoch bigint,
p_sequence bigint, p_desired_revision bigint, p_observed_at timestamptz,
p_observed jsonb) returns redacted counts: known_present, known_absent,
unknown_present. Trusted caller supplies COMPLETE observed snapshot,
not desired peers or tenant/router UUIDs; each item canonical base64
public_key and allowed_ips array of address/prefix strings.
No endpoint, private key, handshake, command output, credentials or
caller-controlled matching boolean. Parse allowed IPs as inet, not
string equality. Match iff exactly one element, IPv4 family,
masklen=32, and inet value equal to immutable tunnel_ip. Multiple
elements (including duplicate IPs) are mismatch, never deduplicated
into a match. Valid drift including IPv6 or broader CIDR may be
observed, but is not matching. Malformed IP/prefix rejected. Malformed,
partial or oversized input is rejected atomically, never treated as
empty. Empty array valid only for actual complete empty observation.
Completeness and acquisition freshness remain trusted-provider
contracts, not something the DB proves from JSON; future fenced
executor must establish that authority. No dry-run invocation.

Reject transaction_isolation other than 'read committed' (including
REPEATABLE READ and SERIALIZABLE) before doing work. Lock control
FOR UPDATE, refuse if disabled, epoch_issued=false, epoch != current_epoch
or <=0, sequence <= last_observation_sequence, or nonpositive
revision. Read committed desired revision using ordinary MVCC SELECT;
reject future revision. **No FOR SHARE, FOR UPDATE, allocator lock
or revision-row lock in the reporter.** Older revision accepted as
evidence, cannot produce readiness. Require READ COMMITTED. After
control lock, use one set-based SQL statement/MVCC snapshot for
catalog lookup and report transformation, including committed revision
validation (ordinary read). Use one sampled DB time for acceptance;
reject observed_at future or older than proposed 30s, and reject
acquisition timestamp regression within an epoch (strict sequence is
primary ordering; equal timestamp permitted at DB resolution).
Recheck age before final acceptance after long processing; fail
rather than publish stale evidence. Caller clocks synchronized.

Bound serialized JSONB text size to 16 MiB (16 * 1024 * 1024 bytes,
octet_length; SQL input already parsed, so future client/transport
also needs a pre-decode byte limit). Validate top-level array, exact
item fields/types, <=65,533 peer entries, <=64 allowed IPs per peer,
canonical base64 key length/nonzero, duplicate public keys, address
and prefix shape, NULLs and malformed input. Use set-based parsing
(jsonb_to_recordset/jsonb_array_elements and unnest/lateral joins,
aggregates); no procedural loop per peer or allowed IP. Parse each
IP as inet; retain multiplicity, do not normalize away duplicates.
Strictly validate unknown keys too, count them, never store them.
Reject unknown peer identifiers if future API ever accepts identifiers;
current API only accepts keys. Match on globally unique public_key.
All known peers including revoked generations are considered.

For each complete report derive candidate rows from all catalogued
peers (bounded lifetime allocator), left joined to validated observed
keys. Absent = present false and configuration_matches false. First
report of epoch (control sequence 0) creates or refreshes all rows
to current epoch, even unchanged state. Subsequent reports insert
missing rows and UPDATE only if (epoch,present,configuration_matches)
IS DISTINCT FROM candidate. changed_at advances only on actual row
change/epoch refresh, never just because a report arrived. Use set-based
INSERT ... ON CONFLICT ... DO UPDATE with distinct-value WHERE (or
filter candidates before upsert, preferred to avoid locking unchanged
rows); no sequence-driven rewrite. Complete unchanged report writes
zero peer rows. Control advances sequence, reported_revision,
observed_at, verified_at, updated_at exactly once only after all
validation and state writes succeed. Normal reports do not generate
audit rows. Rollback restores everything. No per-peer report facts.
Redacted counts can include changed row count for test/measurement;
no keys in results. Unknown keys only counted, readiness not a
substitute for independent firewall/quarantine verification.

### Concurrency and consistency

Desired writers: allocator -> target rows -> revision, with existing
tenant advisory lock where applicable. Reporter serializes only on
control; no explicit revision lock, no allocator or tenant advisory
lock, no explicit row lock on peer/router catalog. Ordinary MVCC
read of revision and peer catalog in one report-statement snapshot
permits desired writer to commit during a long report. The report
can then be accepted with its old revision, but readiness compares
against the now-current revision and is false. Do not relabel old
report with newly committed revision. Never claim future revision.
Newly committed peer after report snapshot lacks current evidence
until next full report. A report about revoked peer remains valid
evidence even during rotation. FK references take implicit KEY SHARE
on immutable peer identities; revocation is non-key UPDATE, compatible
with KEY SHARE. Test actual concurrency, including new generation
insert, retirement and tenant changes while reporting; no assumption
that all DB locking disappears. Reporter does not serialize desired
writes on control; writers never need control lock. The agent must
report immediately after each actually applied batch, not after dry-run
preview, once live reporting is independently approved.

## 5. Path readiness (not actual traffic authorization)

Proposed isp.wireguard_router_path_ready(p_tenant uuid,p_router uuid)
returns boolean STABLE SECURITY DEFINER, no path/address or other
tenant data. Single SQL statement using the same desired predicate,
joining exact generation and control/revision singletons. Never NULL.
All three conditions required:

1. Row exists for current desired generation (unrevoked peer,
   unretired router, active tenant), present AND configuration_matches.
2. Row epoch equals current_epoch > 0 AND control epoch_issued.
3. Control reporting_enabled, last_observation_sequence > 0, its
   reported_revision equals current committed desired revision,
   observed_at and verified_at non-NULL and each within proposed
   30s TTL and not future relative to statement_timestamp().

No per-peer sequence/revision/timestamp check. changed_at is not
freshness; an unchanged row in current epoch is valid when latest
complete report refreshed control. Old epoch rows not ready until
first report refreshes them. Re-read peer/router/tenant in same
statement, so revocation, rotation, retirement and suspension
invalidate readiness for a new statement after commit. Already running
statement or Repeatable Read transaction cannot see later commits;
worker must use a fresh READ COMMITTED statement before dialing.
An observation recorded inside the same statement cannot satisfy readiness.
A long-running statement retains its original MVCC snapshot even
when another transaction commits a revoke; test this explicitly.
Database readiness cannot revoke sockets or provide resource fencing.

Strict global revision equality deliberately invalidates all tenant
readiness on any desired mutation until next fresh report; approved
conservative trade-off. Future agent reports immediately after each
applied batch, including post-mutation observation; measure before
activation. TTL 30s proposed, not measured SLA. Worker separately
validates exact endpoint, port, pin, credential revision and firewall
generation. No dial authorization from this boolean alone. Keep API
applied:false unchanged in 0016. No Router Manager/monitoring caller
wired yet.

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
- SELECT TO isp_migrator USING (true), INSERT WITH CHECK (true),
  UPDATE USING (true) WITH CHECK (true), scoped only to isp_migrator.
  No delete policy/grant in runtime. Singleton tables not forced RLS.

Manager review of #42 verified on PostgreSQL 16 that the original
function-level SET app.system_worker clause fails when creating
functions as the non-superuser isp_migrator. Moving the flag into
function bodies also risks changing readiness snapshot semantics.
Use the verified variant A: remove the three custom function SET
clauses and make the six migrator-only policies unconditional.
Keep readiness a single STABLE SQL statement. Do not add an
out-of-band GRANT SET ON PARAMETER or bootstrap dependency.

Existing 0012 routers, 0013 peers and tenants have FORCE RLS.
Add SELECT TO isp_migrator USING (true) on all three in 0016.
Existing invitation-specific policies remain; no new UPDATE policy
on those catalog tables. This intentionally permits a direct
isp_migrator login to read all tenants, routers and peers and to
read/insert/update applied state. It is a trusted schema-owner
migration role, not a runtime identity, and already has DDL
authority over these objects. Restrict its credentials to migration
and reviewed operator use. This is a broader ordinary-DML privilege
for that role, not a new privilege for isp_app or the lock-only
role. No runtime EXECUTE grants or additional table writes.
Runtime tenant policies stay unchanged, including when a runtime
caller sets app.system_worker. Recheck effective ACLs and test
definer calls from a temporary non-superuser with only explicit
EXECUTE grants in a disposable rolled-back fixture. Never ship
that test role or grants in the migration.

## 7. Upgrade and performance

Minimum PostgreSQL version: 16 (pg_input_is_valid); production/primary
CI target remains PostgreSQL 17. Apply as non-superuser isp_migrator.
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

One complete report reads/compares up to 65,533 catalogued peers,
but writes only changed/missing rows plus a single control update. First report of a new epoch refreshes the full
catalog. No per-peer sequence or freshness churn. Filter unchanged
candidates before upsert where practical to avoid unnecessary row
locks; use distinct-value conflict WHERE as a correctness guard.
Set-based parsing and comparison, maximum 16 MiB serialized payload.
This reduces steady-state writes, not the cost of scanning complete
snapshots. Audit only enable/disable/epoch changes. Measure row
changes, locks, WAL, CPU, memory and latency at expected fleet sizes.
Test unchanged report and small delta versus full epoch refresh.
Never reduce completeness to save resources without new review.
Run-history retention/partitioning deferred. No new external
dependencies or network binaries in migration PR.

## 8. Required implementation tests

All tests only disposable CI databases, no real router/kernel.
Isolated admin fixtures for temporary enable/grants, rolled back or
throwaway database; no production grants shipped.

1. Initial revision 1, disabled control epoch/sequence 0, epoch_issued
   false, all report
   metadata NULL, empty applied. Existing schema 15 peer data preserved.
2. Multi-row INSERT/UPDATE bump once; zero-row/no-op does not;
   revoke+insert rotation may bump twice; rollback restores revision.
3. Retirement trigger, active->paused/closed and nonactive->active bump;
   inactive peers excluded. Ordinary router metadata and tenant display
   name edits do not take allocator lock: hold allocator in another
   session and prove edits complete with short lock_timeout; status
   and retirement UPDATE must contend. Cover actual API SET lists.
4. Concurrent registration, rotation, revoke, retirement, tenant status
   changes and reports. Assert allocator-before-revision for writers,
   reporter only explicitly locks control; hold report transaction
   open after observation and prove desired writer commits without
   waiting on revision. FK KEY SHARE compatible with revoke. No
   partial commits; atomic snapshot revision matches peer set.
5. Empty snapshot carries revision; bounded complete deterministic
   output, no tenant/credential fields. Definer RLS cross-tenant
   reads restricted to trusted migrator and explicitly authorized test
   role. Exercise snapshot, report and readiness with effective
   non-superuser identity and no direct catalog/control access.
6. Cross-tenant mismatched peer/router FK rejected; immutable identity
   and revocation enforced. isp_app reads own rows only, cannot write
   singleton/applied rows or execute internal functions even after
   app.system_worker=on; test PUBLIC and CONNECT-only role.
7. Disabled epoch/report refuse; enabling alone cannot accept a
   report or yield readiness, including re-enable with old epoch.
   begin_epoch alone issues usable epoch; issuance/sequence/metadata
   atomic. REPEATABLE READ and SERIALIZABLE reports rejected. Old epoch, duplicate/backward sequence, future revision,
   stale/future/regressing observation timestamp, malformed JSON,
   partial/oversized report rejected without any changes.
8. Revoked present retained, absence becomes false, unknown counted
   never stored; compare parsed inet values, including equivalent
   IPv4 text, broader prefix, IPv6 and duplicate allowed IPs as
   mismatch. Reject malformed prefix/IP. Old revision accepted but
   not ready. Test 16 MiB bound and per-peer/total limits.
9. First report of epoch refreshes all rows (including unchanged);
   same-epoch identical report changes no peer rows/changed_at
   (verify row versions or write counters), updates control only,
   no audit. Single peer drift changes exactly that row; newly
   catalogued missing row inserted. Second epoch invalidates prior
   evidence, then full refresh restores readiness for unchanged peers.
10. Readiness true only isolated enabled fixture for exact desired
    generation, current epoch and fresh control report at current
    revision. Unchanged older changed_at must not invalidate readiness.
    Revoke/rotate/retire/suspend/disable/stale control/new epoch false.
    Race desired commit during report: old revision accepted but
    readiness false; next complete current-revision report restores.
    A synchronized long-running READ COMMITTED statement retains old
    readiness across a concurrent committed revoke; the next statement
    returns false. This is not socket authorization.
11. Control audit: platform tenant_id NULL, session_user captured,
    correct before/after values for enable/disable/epoch changes,
    one row per such change, no audit for report sequence changes or
    no-op; audit rollback with control. Owner ordinary DML epoch
    decrease, in-epoch sequence reset, deletion/truncation, combined
    enable+issue and marking issued without increment rejected.
    Audit insert failure aborts control change. Do not claim owner
    cannot bypass DDL. No runtime role may mint epochs.
12. Clean install/upgrade from schema 15/Phase 1A upgrade, schema
    version 16, EXPECTED_SCHEMA_VERSION and CI assertions/labels
    applies 3-16. Existing five jobs and PG16/17 labs green (7 total).
    Real agent TLS, helper fencing and dependency review separate.

## 9. Review decisions and remaining gates

Manager approved the desired predicate, atomic snapshot, epoch 0
disabled baseline, global sequence, generation FK, strict global
revision readiness, allocator lock order and migrator-only read
policies. This revision implements the five required design
corrections: report-wide metadata and changed-row writes, no
revision lock for reporter, column-specific lifecycle triggers,
control audit/monotonic epoch guard, and set-based parsed inet
comparison with 16 MiB cap.

Final manager review corrections: audit only enabled/epoch changes;
enabling alone never issues an epoch, and disabling clears issuance.
Only begin_epoch advances/marks issued in the supported API; no
runtime grants. Reject non-READ-COMMITTED reports and test statement
snapshot visibility. Preserve sequence monotonicity within epoch,
clear report metadata on epoch issuance, use changed_at for changes
or epoch refresh only, reject acquisition timestamp regression and
filter unchanged candidates before upsert.
The proposed 30s TTL and complete snapshot scan/write budget remain
unmeasured. Explicitly audit actual API UPDATE lists and concurrency
in implementation. PR #42 implements 0016 separately; manager's
verified variant A replaces the earlier GUC-based policy design.

Fix #40 provider freshness and shared allowed-IP constant before
any live source is wired; post-mutation verification outstanding.
Fencing design, independent firewall quarantine/conntrack, real SQLx
TLS and host guard lab, cargo deny, worker/health tables and
run-history retention are later work. Reporting disabled and no
new roles or grants remain mandatory.

Manager's conditional approval at e046d38 permits the single 0016
implementation once these corrections are reflected; keep this PR docs-only. No live
activation authorized by design approval or migration merge.
