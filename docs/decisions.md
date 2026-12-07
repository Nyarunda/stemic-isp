# Development decisions

Status: implementation baseline through Phase 1B (platform foundation), not a production approval.

- Rust modular monolith; Axum, Tokio, SQLx; Vue 3 + TypeScript. PostgreSQL 17 chosen as a maintained baseline; no claim that it is the latest. FreeRADIUS and WireGuard are introduced in their planned phases. Custom C is deferred until a measured need.
- Use native RouterOS API plus RouterOS 7 REST, with version-specific adapters. No router connectivity or credentials in Phase 1A. Test on spare equipment before OxyWiFi production.
- Tenant context must come from validated authentication and membership, not request headers alone. Set context transaction-locally, use non-owner DB roles, use tenant-aware foreign keys and policies. The current SQL smoke test is not a complete tenant security test.
- Money uses integer minor units or exact decimal, never binary floats. The preliminary journal validator is not a posting engine. Persist payment, balanced immutable journal and outbox atomically; deduplicate consumers and reconcile external operations. Never claim exactly-once delivery from an outbox alone.
- Separate paid, provisioned and connected states. Each ISP owns its Paybill/Till. FUP included in V1. Simple financial journal; no eTIMS integration (external compliance remains the ISP's responsibility).
- Billing clarifications resolved (billing design updated 6 December 2026): purchased hotspot time starts at payment; if switch-on is delayed after payment (router offline, late confirmation), the lost minutes are added back automatically once the customer is online. Pre-printed vouchers still start at first use. Underpayment: kept on the customer's balance by default; each ISP may enable proportional access (minimum amount, eligible plans, days = amount ÷ daily rate). PPPoE periods start on the payment date; a payment before the current period ends starts the next period when the current one ends. Grace period is set per ISP and plan (days; full or reduced speed). Excise duty is not charged for now (setting kept, off).
- Tenant context: always `set_config('app.tenant_id', $1, true)` inside the request's transaction; never session-level. RLS policies use `isp.current_tenant_id()` (migration 0002), which returns NULL for a missing, empty or malformed value so queries match nothing instead of erroring. The isolation test covers both cases and context not surviving COMMIT.
- RADIUS fallback is a design target, not implemented; must preserve expiry, speed and revocations and be demonstrated in the lab. No always-on duplicate local access records.
- Initial performance targets from the feature specification: monitoring overhead <2 percentage points in controlled lab; payment-confirmation to authorization P95 <5s; RADIUS processing P99 <50ms; management link loss detected within 60s in normal conditions. 4 cores/8GB with 100 routers, 10,000 registered, 3,000 simultaneous subscribers is an unproven benchmark hypothesis.
- Before development proceeds to real money or real routers: complete RBAC, MFA, audit persistence, secret storage, command policy, transaction tests, and recovery paths. Pin dependencies via committed lockfiles and run vulnerability checks before merging code. (Phase 1B delivers all of these except router command policy, which belongs to Phase 2.)

## Phase 1B decisions

- **Database roles.** Three roles: `isp_owner` (admin; bootstrap only), `isp_migrator` (owns the `isp` schema; runs migrations; no CREATE on the database, not a superuser, no BYPASSRLS), `isp_app` (runtime; column-level grants only). `bootstrap.sql` is idempotent and hands Phase 1A objects to the migrator.
- **Migrations.** SQLx migrations embedded in `isp-migrate`. A Phase 1A database (has `isp.schema_version`, no `_sqlx_migrations`) is adopted by recording the versions it has with the embedded checksums. `isp.schema_version` is kept and `/health/ready` requires the version this build expects.
- **Request scope.** `app.user_id`, `app.tenant_id`, `app.platform_staff`, `app.system_worker`, always transaction-local, set in one round trip. Tenant scope never includes platform rights. `app.system_worker` is used only by internal workers (outbox relay, key rotation), never from request input.
- **Users are global.** One person may belong to several ISPs (our support staff). An ISP admin cannot see or link accounts that exist in other ISPs; creating a user with such an email returns a conflict and our support team links it. Credentials are read only through `SECURITY DEFINER` functions; `users` has RLS enabled but not forced so those functions (owned by the migrator) can run before any request context exists.
- **Roles.** Fixed catalogue with ranks in Phase 1B (custom per-ISP roles later). A role can be granted or edited only by someone ranked at least as high; nobody changes their own role or status; the last active owner cannot be removed. Owner and finance require MFA; platform staff always require MFA.
- **Sessions.** 30-minute idle and 12-hour absolute expiry (configurable). Sliding refresh is written at most once a minute. Suspending a member revokes their sessions in that ISP; disabling an account revokes all its sessions at next use.
- **CSRF.** SameSite=Strict cookies plus an exact Origin check on every state-changing API request.
- **Journal.** Balance enforced by deferred constraint triggers at COMMIT (works for any number of lines); immutability by triggers and by withholding UPDATE/DELETE grants; idempotency key unique per ISP; a reversal mirrors the original, is itself idempotent, and cannot be reversed.
- **Outbox.** In-process relay library; no message broker yet (NATS is introduced when a second process needs events). Effects inside PostgreSQL are exactly once; external effects must use the event id as their idempotency key.
- **Secrets.** AES-256-GCM, associated data binds tenant and name (and key version for data keys). Master keys come from `ISP_MASTER_KEYS` (KMS later). Values are write-only over HTTP.
- **Dependency audit.** Two RustSec advisories are ignored because the crates (sqlx's optional MySQL/SQLite drivers) are in the lockfile but never compiled; CI fails if they enter the build graph.

## Known limitations (Phase 1B)

- TOTP codes are not yet protected against replay within their 90-second window (store the last used time step per user).
- No password reset, invitation emails or recovery codes yet; the platform admin resets access.
- Login rate limiting is per account (lockout); there is no per-IP limiter yet.
- The client IP is the TCP peer address; behind a reverse proxy, trusted `X-Forwarded-For` handling must be added.
- The outbox relay is a library with tests; no background relay runs until the first real consumer exists.
- Master keys live in environment variables; production should load them from a KMS or secrets manager.
- Custom roles, consent-based support sessions into an ISP, and session listing for users come in later increments.
