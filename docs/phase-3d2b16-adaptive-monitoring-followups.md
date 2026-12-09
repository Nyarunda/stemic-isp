# Phase 3D.2B.16 — adaptive monitoring follow-ups

Schema 32. Mock only. No executable startup, real RouterOS commands,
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
otherwise unchanged; migration 0032 leaves old rows null.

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

## Verified baseline and large-fleet dispatch (2026-12-08)

Source: [PR #86 CI run 48127859988](https://github.com/Nyarunda/stemic-isp/actions/runs/48127859988),
[Rust job 147695681928](https://github.com/Nyarunda/stemic-isp/actions/runs/48127859988/job/147695681928),
head e352f8f18c4492f448522f238dd45eeed12046e8. Both benchmark tests
passed. The log contains the following actual measurements, not
estimates. All ten jobs were covered in each mode, 40 commands,
zero skips, ten tenant rotations and 19 ms enrollment.

| Size | Mode | Sweep s | Reads/s | Tick p95 ms | CPU ticks | Baseline RSS KiB | Sampled peak RSS KiB | Sampled peak busy DB |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 10 | normal | 1.767 | 5.66 | 186.708 | 8 | 98924 | 99116 | 1 |
| 10 | low | 2.474 | 4.04 | 358.815 | 9 | 98856 | 99080 | 1 |

The ten-router case has only one tenant, so it does not measure the
six-versus-two-tenant admission budget at scale. It cannot establish
the comparative CPU/RAM benefit of low-resource mode. At larger
sizes, the existing 80-second sweep limit can be reached before all
jobs finish; record such a run as incomplete rather than extrapolate
or treat it as passed. The harness currently stops before repeats,
and does not print a full result row on incomplete coverage.

Manual dispatch: use CI workflow on main, choose mock_fleet=100,
500 and 1000 in separate runs. Each run already exercises both modes
in separate disposable databases. An authenticated repository operator
can invoke (from their own GitHub CLI session):

```sh
gh workflow run ci.yml --repo Nyarunda/stemic-isp --ref main -f mock_fleet=100 -f soak_minutes=3
gh workflow run ci.yml --repo Nyarunda/stemic-isp --ref main -f mock_fleet=500 -f soak_minutes=3
gh workflow run ci.yml --repo Nyarunda/stemic-isp --ref main -f mock_fleet=1000 -f soak_minutes=3
```

Record the exact run/head, environment, both result lines or failing
assertion, coverage, CPU ticks, sampled RSS and busy DB connections.
The connected GitHub interface used for this update supports reading
workflow runs and rerunning existing jobs but does not expose a
workflow-dispatch operation. At the time of the baseline update the larger runs had not been
started; subsequent measurements are recorded below. Do not substitute theoretical
numbers. No live targets or credentials are involved.

## Large-fleet evidence workflow (follow-up, schema 34)

The initial 100, 500 and 1000 router runs are recorded below. The GitHub
connector cannot manually dispatch a workflow. A separate
`mock-fleet.yml` experiment is proposed to run the six requested
size/mode combinations automatically on relevant PR changes and
also support operator manual dispatch. Each job has its own
disposable database and local loopback mock endpoints. No product
code, schema, real router connection, network enforcement or
activation changes. The existing seven CI jobs remain intact.

The benchmark retains its bounded 80-second initial-sweep window,
with the existing scheduler and no accelerated due timestamps.
It emits the number of unique successfully observed jobs,
total publications and `complete` alongside its original metrics
before asserting full coverage. An unexpected incomplete run still fails. A specifically bounded
1000-router low-resource outcome may be expected-incomplete; it is
never a fleet capacity pass. A setup or transport
failure may produce no measurement. The separate jobs do not
cancel one another on failure and use at most three CI runners
at once. Compare results with the same build/profile, runner
environment and tenant distribution; CPU/RSS are process-wide
and database load is sampled busy connections, not server CPU
or query latency.

Record each actual run, commit, status and result line, including
partial runs. Do not fill pending results with theoretical
throughput. A later separately reviewed benchmark can study
sustained recurring coverage; no production capacity claim follows
from this one initial sweep.

## Observed large-fleet results — 2026-12-09

Source: [PR #97 matrix run 48221507468](https://github.com/Nyarunda/stemic-isp/actions/runs/48221507468),
head d77294bdd881fdd00f0d45249189030ba5e5b2f1. Ubuntu CI, PostgreSQL 17,
Rust test profile; one mock listener per tenant, up to 100 routers per
tenant. These are initial-sweep measurements, not production capacity.

| Size | Mode | Unique / requested | Sweep s | Reads/s | Tick p95 ms | CPU ticks | Baseline RSS KiB | Sampled peak RSS KiB | Peak busy DB | Observed outcome |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| 100 | normal | 100/100 | 20.095 | 4.98 | 285.148 | 114 | 99152 | 99400 | 1 | complete |
| 100 | low | 100/100 | 18.707 | 5.35 | 237.812 | 112 | 99088 | 99308 | 1 | complete |
| 500 | normal | 500/500 | 19.584 | 25.53 | 198.998 | 370 | 118612 | 118936 | 5 | complete |
| 500 | low | 500/500 | 48.361 | 10.34 | 192.959 | 644 | 118944 | 119092 | 2 | complete |
| 1000 | normal | 1000/1000 | 37.095 | 26.96 | 227.416 | 1194 | 118728 | 119064 | 6 | complete |
| 1000 | low | 856/1000 | 80.173 | 10.68 | 194.684 | 882 | 118660 | 118840 | 2 | incomplete |

The original 1000-low job failed its coverage assertion (856/1000,
3424 commands, zero skips, 85 rotations, 4329 ms enrollment).
The other five jobs passed. Standard CI passed 7/7. Preserve that
original failed result; the new policy does not retroactively
claim success. Normal mode covered all 1000 in 37.095 s; low mode
covered 85.6% in its bounded window. Low mode constrained sampled DB
concurrency to two rather than six, but did not demonstrate reduced
peak process RAM. The incomplete run's CPU ticks are not comparable
as equal-work totals. 500 is the largest tested complete low-mode
fleet; 856 is observed coverage, not a universal hard fleet ceiling.

Decision: record the measured limitation (option a), no scheduler
tuning or longer window. Future runs may report expected_incomplete
only for size=1000/low, only after reaching the 80-second deadline,
with 800–999 distinct successful reads, publication count equal to
distinct count and exactly four commands per published read.
800 is a conservative proposed regression floor (not a measured
capacity rating); any lower coverage fails. A complete result is
also accepted. All other scenarios require complete coverage.
Setup, formatting, migration, transport, duplicate-read, and
command-count failures still fail; no continue-on-error.
The workflow explicitly labels outcome, and green expected-incomplete
means the evidence contract passed, not that all routers were read.

No production or live-network capacity, availability, resource
savings or activation claim follows. Sustained pacing and fairness
at other tenant distributions remain unmeasured.
