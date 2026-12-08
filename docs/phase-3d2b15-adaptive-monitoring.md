# Phase 3D.2B.15 — adaptive mock router monitoring

This code-only slice uses schema 29 and requires no migration. The SMS
lane retains 0030. The API executable never constructs the scheduler.
Only the existing explicit numeric loopback mock transport and its
three allowlisted print commands are used. No real router, WireGuard,
firewall, RADIUS, real TLS lab or access activation is authorized.

## Adaptive policy

A successfully published current-revision attempt schedules the next
read from publication time:

| Condition | Seconds including deterministic jitter |
| --- | --- |
| New or changing observation | 89–98 |
| Stable observation | 100–109 |
| Router CPU or memory at least 85% | 149–178 |
| Low-resource scheduling mode | 240–269 |

Stability compares the immediately previous successful current-revision
attempt (at most 10 minutes old) to the new sample: CPU and memory within
five percentage points, same numeric RouterOS version, interface count
and package count. A failure, absent sample, changed revision or changed
inventory cannot establish stability. No extra history or query is
required beyond the existing latest attempt/last-good read. Router
pressure reduces monitoring load rather than adding commands.

Retryable failures use a bounded increasing ramp of 149–178, 240–269,
then 270–299 seconds. Low-resource failure handling never shortens a
retry. Expired claims use the same normal ramp; cancellation still
falls back to original 45-second claim expiry. Five attempts, 24-hour
retry deadline, 30-second monotonic read limit, five-second command
limit, exact claim and revision checks, TLS and authentication terminal
handling, and manual cooldowns are unchanged.

## Local resource pressure and fairness

The harness samples SQLx pool occupancy and available local read slots
once per tick. At least half the pool busy, at most three available
slots, or explicit test-only low-resource override selects a two-tenant
turn. Otherwise a turn attempts up to six tenants. Keep two local slots
as manual-read headroom at dispatch; this is a best-effort local hint,
not a reservation across competing processes. If the pool is fully busy
or fewer than three slots are available, defer the turn without moving
the round-robin cursor. The database still enforces the existing
eight-slot global read limit and one lease per tenant.

No separate DB connection, lock, permit or query is held during
transport. The local budget cannot guarantee global cross-replica
fairness or manual capacity, and sustained pressure can defer scheduled
work indefinitely. The harness override is not exposed through a
production configuration or browser API. Process CPU, resident memory
and operating-system pressure are not sensed directly; pool occupancy
and read slots are only local load proxies.

## Health status and resources

The existing health route adds an additive status field:
unknown (no current-revision evidence/blocked), stale (outside the
existing two-minute observation TTL), unreachable (current timely
timeout/unavailable), degraded (current timely TLS/authentication/
invalid reply, incomplete success evidence, or CPU/memory at least
85%), or healthy (current timely complete matching last-good and no
resource threshold exceeded).

The existing healthy/fresh/complete booleans preserve their historical
transport-observation meaning for compatibility. A successful but
resource-stressed read can therefore have healthy=true and
status=degraded. Neither field authorizes any network operation.
Low-resource/degraded schedules can deliberately exceed freshness.
Never extend observation TTL or make historical last-good data healthy
to disguise this. The previous complete sample remains separately
available as last-good. No device uptime property, individual interface
names/status history or new RouterOS commands are collected in this
slice; the current bounded numeric CPU, memory, version, interface
count and package count are retained.

## Evidence and remaining work

Pure policy tests exercise every jitter byte, stability thresholds,
failure bounds, classifications and admission caps. Existing loopback
integration tests are extended for unknown/healthy states, mock-only
pressure deferral, two-tenant turns over three tenants, preserved
freshness and persisted adaptive cadence. The existing CI soak and
baseline remain unchanged; they measure the general API, not a full
adaptive fleet. Report actual scheduler CPU, RSS, DB acquisition time
and throughput in a separately reviewed disposable mock benchmark
before choosing production defaults. No measured resource savings or
production sizing claims are made here.

Thresholds and intervals are proposed initial mock defaults for review,
not tenant-facing configuration. The independent fencing/firewall
gate and all real network operations remain blocked.
