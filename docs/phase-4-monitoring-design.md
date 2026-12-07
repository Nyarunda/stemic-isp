# Phase 4 — low-resource router monitoring (proposal)

Design only; no collector, scheduler, schema or live network calls are
implemented. Phase 3E/3F must provide authorized overlay reachability and
persistent API-SSL sessions. The WireGuard lab activation and firewall
gates must pass before any real polling.

## Metrics and collection budget

| Metric | Source / fields | Healthy default |
| --- | --- | --- |
| CPU | /system/resource/print: cpu-load | 60 seconds |
| Memory | same call: total-memory, free-memory | 60 seconds |
| Uptime | same call: uptime | 60 seconds |
| Interface traffic | /interface/print: .id, name, type, running, rx-byte, tx-byte (capability checked) | 120 seconds |

Use the native RouterOS engine with explicit .proplist and version-aware
field selection. No per-interface command fan-out, packet capture, broad
configuration export, or credentials in collected fields. A missing or
unsupported field is unknown, not zero. Compute utilization and bit rates
from counter deltas and monotonic elapsed time; discard invalid deltas
after reboot, reset, missing data or interface identity change. Keep raw
counters as unsigned values without signed-overflow conversions.

Provisional hard budget: at most two monitoring commands per router in
any rolling 60-second window, including retries, one in-flight monitoring
command per router, 5 seconds per command, at most 512 interface rows and
256 KiB of decoded response per command. A response exceeding the cap is
discarded as incomplete, not treated as a complete interface inventory.
The existing engine's limits must be verified before implementation;
if it cannot enforce these caps during decoding, do not enable polling.
Normal schedule uses one resource call each minute and one interface
call every two minutes, with deterministic per-router staggering.
No catch-up bursts or immediate retries. Timeout/overload backs off to
2, 4, 8 then 15 minutes; return gradually to normal. Small or overloaded
routers can use 120/300-second intervals or slower; never exceed the hard
budget. Monitoring yields to authentication and operator commands.

## Scheduling and isolation

Use a bounded asynchronous worker pool in the existing Rust architecture,
not a task per router or a separate service per metric. Provisional global
cap 32 in-flight polls, per-tenant cap 4, fair scheduling, bounded queue,
drop obsolete jobs instead of accumulating work. Avoid holding a database
transaction during network I/O. Respect the Phase 3F shared session limits.
Before every poll revalidate active tenant, non-retired router, applied
peer generation and authorized unique overlay /32 plus approved API-SSL
port. No direct dialing of tenant-provided management IPs, alternate
endpoints, DNS, plaintext or fallback to public management interfaces.
Verify certificate before authentication; stale or revoked route means
skip and cancel pending work. Never log passwords, keys or raw replies.

## Data storage

Proposed PostgreSQL tables (migration 0014 or later, only after separate
schema approval): latest router metrics keyed by (tenant_id, router_id);
append-only timestamped router resource samples and interface samples
with composite tenant/router foreign keys, tenant RLS, bounded batch
writes and time-based partitions. Stable interface identity must be
reconciled with RouterOS reboot/reconfiguration before delta calculation.
Store observed_at, ingestion time, collection outcome and field validity.
No secrets or raw responses. Latest status must distinguish online,
offline, unknown/stale and administratively disabled; a failed poll is
not definitive evidence of a router outage. Do not mark subscribers expired.

Provisional retention: raw samples 7 days, hourly aggregates 90 days,
daily aggregates 365 days, batched deletion/partition drops. Latest-state
writes are idempotent by observation identity and monotonic in observation
time. Keep tenant filtering and indexes on tenant/router/time; no
cross-tenant aggregates in ISP dashboards. At the default schedule,
1,000 routers produce 1.44M resource rows/day and 720k interface-poll
batches/day; actual interface rows scale with interfaces per router
(e.g. 10 each means 7.2M/day). Measure storage/WAL and query costs before
selecting partitions, retention and aggregation policy. Avoid premature
Redis, NATS or a second database.

## Validation and next gates

Mock tests: field availability, counter reset/rollover, timeout,
cancellation, capped responses, budget under retry, fairness, tenant
isolation, stale and revoked peer generation, and restart without
catch-up storm. Synthetic scale test measures collector CPU/RSS,
PostgreSQL writes/WAL, queue depth and impact on existing API latency.
Lab test compares baseline router CPU with polling enabled; target
average increase under 2 percentage points, not a measured claim.
Validate smallest target hardware and RouterOS versions, including
interface field compatibility. Tune defaults from evidence.

### Physical hardware acceptance protocol

Use an approved isolated lab with at least a low-end hEX RB750Gr3
and a larger router, representative supported RouterOS versions, and
repeatable idle and traffic-loaded workloads. For each workload,
compare baseline (polling disabled) with normal and low-resource
schedules, using alternating matched runs of at least 30 minutes
after warm-up, three repeats where practical. Measure router CPU
(mean and p95), free memory, throughput, packet loss, forwarding
latency, API response sizes, command counts and timeouts using the
same independent measurement method in every run. Include the cost
of the measurement itself in the baseline. Record model, firmware,
traffic mix, interface count and collector version, not credentials.
Exercise 512-interface and 256-KiB limits with mocks first; validate
actual field support and response bounds on hardware. Compare a
disconnected or overloaded device with healthy peers to confirm
backoff and fairness. A model passes only if the mean CPU increase
is below 2 percentage points and there is no material forwarding
regression or resource pressure; establish workload-specific limits
before activation. If a model fails, lengthen intervals, narrow
fields or disable that metric, then rerun. Publish measured results
and approve per-model defaults before deployment; no hardware result
is claimed yet.
No schema or code until this design is approved; no live poll until
the separately approved lab, executor and firewall activation gates.
