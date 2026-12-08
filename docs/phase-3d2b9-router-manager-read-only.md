# Phase 3D.2B.9 — read-only Router Manager (mock only)

Owner decisions supersede earlier design notes: WireGuard hub is a dedicated
cloud VPS, with provider console for out-of-band recovery. Existing MFA-gated
write-only registration/credential rotation remains; no reveal/read endpoint.
The hotspot duration will start at first confirmed activation, with a maximum
24-hour redemption window persisted once and never extended by retries. No
hotspot activation, payment or firewall implementation is included here.

The executable has no mock target configured and will record a redacted
blocked test-connection result without decrypting credentials or dialing.
Only a test harness can inject a tenant/router-bound loopback mock socket;
no registered management address is dialed. The mock transport uses API-SSL
only, with the existing pinned certificate and a separate CA validation
path exercised in protocol tests. No REST or plaintext fallback. The existing
inventory schema stores pins; no CA enrollment schema is added.

GET /api/routers/{id}/observation and /health require routers.read and
tenant context. POST /api/routers/{id}/test-connection requires
routers.manage plus MFA and mutation-time authorization revalidation.
All new responses are mock-only, with fixed result codes and numeric
metrics, no internal address, username, password, pin or raw router reply.
The existing registration/rotate inventory metadata contract is unchanged.

Migration 0021 adds only router_observations: forced RLS, composite tenant
FK, one latest row per router (bounded retention), two-minute freshness
from observation start, and typed fields with constraints. Revision
covers both router and trust/credential changes under existing 0012.
Stale, incomplete, superseded and retired observations cannot report
healthy. Health means a fresh complete mock read, not proof of production
reachability or threshold-based performance classification.

A process semaphore and database advisory transaction slots cap reads at
eight globally, with a tenant/router-specific advisory lock and locked
inventory revision to prevent concurrent reads/credential rotation.
There is no queue or automatic retry. Persisted per-device retry delay
is 60–89 seconds after complete reads, 120–149 seconds after failures.
The bounded mock read holds a DB transaction for its duration; this is
deliberately lab-only, and a future production worker must separately
review the transaction/lease architecture. TLS connect and authentication
share five seconds, commands five seconds each, total transport read 30
seconds. At most 256 rows per command, 4 KiB per sentence and bounded
reply queue. Only three fixed print commands are emitted after login.
A malformed, oversized, truncated or incomplete response is a failure.

Tests use loopback TLS mocks and disposable PostgreSQL fixtures. The
new read path cannot authorize mutation, activation, real networking,
firewall or WireGuard operations. Fencing and verified firewall remain
mandatory before a separate owner-approved activation phase.
