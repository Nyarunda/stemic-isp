# Phase 3D.2B.16 — adaptive monitoring follow-ups

Schema 31. Mock only. No executable startup, real RouterOS commands,
MikroTik, WireGuard, firewall, real TLS/RADIUS lab, payment or activation.
The prior observation TTL remains two minutes.

## Health and polling context

The health API adds polling_slowed and polling_slow_reason. The reason
(router_pressure or local_pressure) records the cadence selected by
the last successful scheduled observation, atomically with that
observation and last-good copy. It is not evidence of a running worker,
actual next due time or connectivity. It remains visible when that
sample becomes stale, but clears on manual/failed publication or a
changed/retired revision. An old historical success cannot carry the
flag into a failed current attempt. The observation response is
otherwise unchanged; migration 0031 leaves old rows null.

Authentication and TLS failures are separate actionable statuses,
authentication_failed and tls_failed. They remain actionable when
the failed observation ages, until a new attempt or router revision
supersedes it. Fresh/healthy remain false. Unknown takes precedence for
a changed/retired revision. Other failed results still age to stale.
No status authorizes an effect or exposes a credential or pin.

## Rotation estimates (not latency guarantees)

TickReport contains a process-local completed tenant-list rotation
counter, configured tenant and target counts, and next tenant offset.
A turn with no admission budget does not advance. Skipped tenants count
as visited, not completed device polls. The counter resets on harness
construction and saturates at u64::MAX. No new database persistence or
global fairness claim.

With instantaneous turns at five-second pacing, a traversal of T
configured tenants takes ceil(T / budget) turns. At 1,000 tenants with
one router each, normal budget 6 gives 167 turns (~835 s); low budget 2
gives 500 turns (~2,500 s); budget 1 gives 1,000 turns (~5,000 s).
A zero-budget or permanently contended tenant has no finite wait bound.
For 10 tenants with 100 devices each, each device needs its own turn;
at least 167 normal or 500 low turns are needed for an initial 1,000
read sweep, possibly more due to turn boundaries, cooldown, terminal
rows or contention. These are optimistic capacity arithmetic, not
measured latency; slow I/O, skipped timer ticks, retries, process
restarts and independent replicas all change real coverage.

## Regression and benchmark

New tests cover actual scheduler high-CPU success and all three
retry bands, synthetic expired claims with old-token jitter, health
API status mapping and current-revision invalidation, historical
slowdown without TTL extension, and local rotation accounting.
The mock resource reply can set a bounded CPU value; the client
still issues exactly the same three read commands.

The CI benchmark runs the ignored adaptive_mock_fleet_benchmark test
in a fresh disposable local router_bench_ci database for each mode.
The test checks CI=true and localhost test database names, registers
synthetic routers through the existing API, and injects numeric
loopback-only mocks. At most 100 routers per tenant, a mock listener
per tenant. It exercises actual scheduler, encrypted credential
reads, SQL claims and publication; no live device or external service.

Normal and low modes run separately, default fleet size 10. Manual
CI workflow input mock_fleet accepts 10, 50, 100, 500, 1000.
A successful initial sweep must cover every unique job and exactly
four mock commands per router (login plus three reads). The harness
accelerates turns without waiting five seconds, stops at 80 seconds,
and refuses incomplete coverage or repeated reads. This tests a cold
initial sweep, not a sustained recurring workload. If a fleet exceeds
that window, review the result and design a paced benchmark instead
of manipulating timestamps or claiming the fleet was covered.

Output MOCK_FLEET_RESULT records enrollment duration, wall time,
reads per second, process CPU ticks (CI prints getconf CLK_TCK),
baseline and sampled peak RSS KiB, sampled peak busy DB connections,
turn p95, skipped turns and rotations. CPU/RSS include loopback mocks
and the monitoring sampler, not PostgreSQL's own process resources.
Pool sampling every 10 ms is an approximate peak, not exact acquisition
latency. No production resource sizing or performance improvement is
asserted until actual comparable runs are collected. Large-fleet
recurring coverage, host pressure sensing and DB acquisition timing
are future work. Independent fencing and firewall gates remain blocked.
