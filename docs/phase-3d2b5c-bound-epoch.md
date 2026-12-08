# Phase 3D.2B.5C — database-bound pending epoch

Migration 0019 only; 0001–0018 unchanged. No runtime grants, roles created,
credentials, activation, real network, or helper/agent integration. The
only API change is raising the minimum schema version to 19.

## Authority and lifecycle

An empty owner-only installation singleton must be explicitly provisioned
with nonzero installation, resource and primary incarnation UUIDs. It is
write-once; no automatic failover, reset or reprovisioning. The existing
0016 reporting flag stays unchanged (disabled by default). An append-only
issuance ledger binds a DB-assigned epoch to the actual issuer backend PID,
backend start, PostgreSQL postmaster start, installation/resource/primary
identity, controller incarnation and helper challenge. Unique session,
controller and challenge prevent repeated issuance from the same run.
History is retained (one row per committed issuance, not per operation).

The issuer must be the dedicated original login isp_wg_agent, not an
effective SET ROLE or caller-provided PID. The wrapper requires read-write
primary, READ COMMITTED and the exact original exclusive advisory pair
(1398036295,1) in the current database. Serialize with 0016 control,
then use its private monotonic issuance function and insert the binding in
the same transaction. A rollback is invisible. A committed epoch is
pending, never automatically recovered on ambiguous commit or retried.

The independent isp_wg_verifier login can be granted only the boolean
verification wrapper, which matches the committed binding and current
enabled/issued epoch, postmaster incarnation, live backend start and exact
lock. It cannot issue, report, inspect raw tables or change state. Fresh
READ COMMITTED query on the designated pinned endpoint; no reconnect for
the admitted run. The report wrapper separately checks the original issuer
session, epoch, committed transaction and live binding, serializing against
control changes, then delegates payload/sequence validation to 0016.
It is deliberately ungranted until the real helper protocol is reviewed.

## Explicit grant and identity caveat

PostgreSQL restricts other sessions' backend_start. The non-superuser
migrator-owned definer cannot assume it can see the agent's start time.
The CI fixture uses a narrowly directed INHERIT membership of the restricted
agent role **to** the migrator (SET false), not the reverse and not
pg_read_all_stats. The tests first prove refusal without this membership.
This exposes the restricted agent session statistics to the already trusted
schema owner; no broad cluster statistics grant is required. Deployment
provisioning, role membership and privilege review remain explicit operator
decisions; migration creates no roles and grants no wrapper EXECUTE rights.
Role names isp_wg_agent (existing lock login) and isp_wg_verifier are the
proposed narrow login split; exact session_user is checked inside each
definer even if a grant is accidentally added to another role. PUBLIC
and isp_app receive no new access. Raw 0016 functions remain ungranted.

## Limits and next increment

pg_locks does not identify session-vs-transaction advisory locks. The
independent verifier must check AFTER confirmed commit; a transaction-only
lock cannot pass that check. The original pinned actor must never unlock
and reacquire within an admitted run. This is not proof against a malicious
trusted issuer deliberately reacquiring the lock; actual exclusive helper
authority, host lock and supervisor proof remain mandatory. Database
identity cannot prove unique primary across split brain or simultaneous
DB/disk restore. Manual external fencing and a separate reviewed recovery
procedure are required. No automatic failover. The immutable installation
is deliberately not editable by the agent or verifier.

Database issuance returns a pending number, not an admission acknowledgement.
5D must independently verify the committed grant, compare against the
protected journal high-water, persist and re-read the recovery-marked record
BEFORE acknowledging admission. If persistence/commit is uncertain, stop;
do not reuse the epoch. The database cannot attest to a filesystem write.
No live report grant, actual report adapter or path permission is introduced
here. The CI report grant is for simulated empty observations only.

## Validation

CI applies all 19 migrations as the existing non-superuser migrator in a
disposable PostgreSQL 17 database; separate original and competing agent
sessions and independent verifier exercise absent/incorrect/shared locks,
missing statistics visibility, disabled/unprovisioned config, wrong primary,
read-only/repeatable-read refusal, uncommitted invisibility, commit, contention,
duplicate session/challenge, wrong-session report, transaction-only lock,
rollback, release, disable/re-enable, backend exit and monotonic epochs.
The upgrade check expects 19. No TLS client, physical host fencing, actual
journal acknowledgement or live effects are exercised by this SQL test.
