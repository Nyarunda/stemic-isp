# Phase 1C.3 — trusted proxies, load protection and performance

## Deployment boundary

TRUSTED_PROXIES is empty by default. The API uses the TCP peer unless it
matches an explicitly configured IP or CIDR. For trusted peers it examines
X-Forwarded-For from right to left (at most 16 hops), stops at the first
untrusted address, and ignores the client-supplied prefix. Malformed or
overlong chains fall back to the nearest trusted hop.

Only trust actual proxy addresses or dedicated proxy subnets. The edge must
overwrite incoming forwarding headers or append the verified peer address,
and each subsequent trusted proxy must append its own observed peer.
Restrict direct backend ingress to the configured proxies in production.
Do not trust shared client subnets or the entire internet. For a local
reverse proxy on the same machine, TRUSTED_PROXIES=127.0.0.1 is appropriate
only if clients cannot directly connect from that address. When using
Cloudflare or another external edge, configure the actual topology and
test the header chain; don't blindly trust an arbitrary CDN header.

## Resource limits

- PostgreSQL acquisition timeout maps to HTTP 503 with Retry-After: 1.
  Authentication throttling returns 429 with Retry-After: 60.
- Argon2id retains the existing 19 MiB, two-pass parameters. Dedicated
  hashing threads prevent unbounded growth in allocator arenas associated
  with a changing blocking-thread pool. Worker and queue permits survive
  HTTP cancellation; up to eight pending/running jobs per configured worker
  can wait for up to five seconds.
- Default four workers imply approximately 76 MiB of Argon2 working memory,
  in addition to other process allocations. Allocator retention is expected;
  this is not a hard upper bound on total RSS.
- IP and global authentication limits remain process-local, fixed-window
  limits. IPv6 is grouped by /64. Distributed sources can still exhaust
  the shared 6,000/minute budget and deny new sign-ins until the window
  resets. Distributed enforcement, edge abuse protection and fair admission
  are follow-up work. Existing signed-in traffic has separate paths.

## Observed CI baseline

Run 47770338276, head a4d6d654fbb348f4d4334669f3982527bf605266,
PostgreSQL 17, four CI CPUs, 16 database connections, four hashing workers,
four ISPs and three minutes of steady mixed load.

| Measurement | Observed |
| --- | ---: |
| Steady requests | 136,807 |
| Throughput | 760 requests/s |
| Unexpected steady responses | 0 |
| Overall steady P99 | 26.5 ms |
| API CPU time per request | 0.625 ms |
| Steady RSS start / end | 83.1 / 85.2 MiB |
| Second-half RSS growth | 0.039 MiB |
| Flood peak RSS | 86.5 MiB |
| Flood API CPU | 0.61 cores |
| Successful signed-in flood probes P95 | 20.6 ms |
| Abandoned sign-ins RSS before / after | 86.5 / 86.8 MiB |
| Follow-up invalid sign-in | 401 in 25 ms |
| Database pool peak | 16 connections |
| Pool recovery readiness | 200 in 1 ms |
| Idle recovery RSS | 91.4 MiB |
| Idle recovery CPU | 0.00% |

The run passed 17 checks and failed one: round 12 of the 16-way concurrent
reversal test returned one HTTP 500. PostgreSQL logged a 23505 violation
of journal_entries_tenant_id_reverses_entry_id_key, followed by 25P02
(current transaction is aborted). The memory and recovery checks passed.

These are reference measurements, not production capacity claims. The
flood probe reports successful responses only; 401 responses are not
necessarily a direct count of password hashes. The pool load peaked at
16 connections but all 6,596 replies were 200: it did not itself exercise
the 503 timeout path (a unit test covers the error mapping). API CPU/RSS
do not include the database or load generator.

## Reversal follow-up

The insert previously targeted only (tenant_id, idempotency_key) in
ON CONFLICT. The independent (tenant_id, reverses_entry_id) unique
constraint could still raise 23505, aborting the entire transaction.
The conflict handler then queried inside that aborted transaction.

Use targetless ON CONFLICT DO NOTHING and explicitly classify the result:
a reversal must find the winner by tenant and original entry; an ordinary
posting must find its idempotency key and match its fingerprint (or legacy
fields and lines). Unrelated conflicts are rejected, never reported as
success. Other database errors propagate directly. No exception-recovery
query is made inside a failed transaction. This relies on PostgreSQL's
default READ COMMITTED isolation and separate follow-up statements.

The regression test repeats concurrent reversal requests and deterministically
exercises the independent unique constraint by posting a late reversal
candidate with a different key. It checks the same reversal ID, one reversal
row, two lines, one outbox event and a usable transaction. The old targeted
insert would reject that candidate. The new test and the existing 16-way
20-round soak must pass in CI before review. The fix adds no dependencies,
migration, global lock or extra round trips to successful new postings.

## Validation

CI runs the three-minute mixed soak on pull requests, plus the locked Rust
and Vue checks, migration upgrade, and database negative controls. The
soak job uploads soak.json and api.log even on failure.

After the workflow is on the default branch, use Actions -> CI -> Run
workflow, select the desired branch and set soak_minutes to 30 or 60.
Use an isolated test database and disposable accounts. The harness creates
test tenants, accounts and journal entries and deliberately floods the
authentication endpoint. Never run it against production.

A passing short soak is not proof of a leak-free process, sustained
capacity, or protection against distributed denial of service. Require
a successful 30–60 minute run with representative hardware before declaring
Phase 1C.3 fully validated. Invitation/consent work remains independent.
