# Stemic ISP

ISP billing and network management platform: Rust backend, Vue 3 frontend, PostgreSQL. This repository is at **Phase 1B: secure platform foundation**. It has no billing integrations, router connections or C agents yet; those start in Phase 2.

## What is included

| Area | Implementation |
|---|---|
| Database roles | `isp_owner` (admin, bootstrap only), `isp_migrator` (owns the schema, runs migrations), `isp_app` (runtime; never superuser, never `BYPASSRLS`) |
| Migrations | SQLx migrations (`migrations/`), applied by `isp-migrate`; existing Phase 1A databases are adopted automatically |
| Tenant isolation | Row-level security on every tenant table, driven by transaction-local settings set only after the server validates the session and membership; tenant-aware composite foreign keys |
| Identity | Users, fixed roles (owner, admin, finance, support, technician, viewer), granular permissions, memberships |
| Authentication | Argon2id passwords (bounded concurrency), lockout, 256-bit session tokens in HttpOnly SameSite=Strict cookies with only their hash stored, idle and absolute expiry, logout and revocation |
| MFA | TOTP (RFC 6238) with encrypted secrets; required for owner and finance roles and for platform staff |
| Authorization | Server-side permission checks per route; privilege-escalation guards; last-owner protection |
| Audit | Append-only audit log (UPDATE, DELETE and TRUNCATE rejected in the database) |
| Financial journal | Integer minor units; balanced at COMMIT; immutable; idempotency key per ISP; single reversal per entry |
| Outbox | Transactional outbox with an idempotent relay (`FOR UPDATE SKIP LOCKED`, `processed_events`) |
| Secrets | Envelope encryption (AES-256-GCM): per-ISP data keys wrapped by versioned master keys; master-key rotation |
| Frontend | Studio Admin design system, app shell, sign-in, two-step sign-in, staff and roles, audit log, journal, credentials, platform ISP list |
| CI | fmt, clippy, unit and integration tests on PostgreSQL 17, fresh install and Phase 1A upgrade tests, SQL isolation test, API smoke test with baseline measurements, cargo-audit and npm audit, locked installs |

## Run locally (Windows PowerShell, from the repository root)

Prerequisites: Git, Rust via rustup (the pinned toolchain installs automatically), Node 22.12+ or 24, Docker Desktop with Linux containers.

```powershell
Copy-Item .env.example .env
docker compose up -d db          # creates roles and the isp schema on first start
cargo run --bin isp-migrate      # applies migrations as isp_migrator

# First platform admin (password from the environment, never the command line)
$env:ISP_ADMIN_PASSWORD = 'choose a long password'
cargo run --bin isp-migrate -- create-platform-admin --email you@stemic.co.ke --name "Your Name"
Remove-Item Env:ISP_ADMIN_PASSWORD

cargo run --bin isp-api          # http://127.0.0.1:8787 (API_BIND in .env; the frontend proxy expects this port)
```

In a second terminal:

```powershell
cd frontend
npm ci
npm run dev                      # http://127.0.0.1:5173
```

Sign in as the platform admin and set up two-step sign-in. Create an ISP under **ISP organisations** to invite the first owner; staff also join by invitation. Configure email delivery or explicit loopback-only development delivery first (see [invitation configuration](docs/phase-1c-invitations.md)). The recipient chooses their own password and completes required MFA. Administrator-created initial passwords are no longer supported.

### Upgrading a Phase 1A development database

A database created by the Phase 1A Docker init script keeps its data. Run the bootstrap once as the admin, then migrate:

```powershell
Get-Content infrastructure/postgres/bootstrap.sql -Raw |
  docker compose exec -T db psql -U isp_owner -d isp -v ON_ERROR_STOP=1 `
    -v migrator_password=local_migrator_only_change_me -v app_password=local_app_only_change_me
cargo run --bin isp-migrate
```

`isp-migrate` records the versions the database already has (`baseline: recorded existing migration 1`, `2`) and applies the rest.

## Tests

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

On Linux, macOS or WSL, `scripts/check.sh` runs the same checks in CI's order and says plainly what it had to skip (no `cargo`, no database, no `node_modules`). `scripts/check.sh fmt` needs only `rustfmt`; `--fix` rewrites formatting first. A pass with skips is not a full pass: CI is the final check.

Integration tests run against a migrated database when `TEST_DATABASE_URL` (as `isp_app`) and `TEST_MIGRATION_URL` (as `isp_migrator`) are set; otherwise they print `skipping` and pass. CI always sets them. The SQL isolation test:

```powershell
Get-Content tests/tenant_isolation.sql -Raw | docker compose exec -T db psql -U isp_owner -d isp -v ON_ERROR_STOP=1
```

## Security model in brief

- The browser never chooses the tenant. The active ISP is stored on the server-side session and is set only after membership is verified; every request reloads it from the database.
- Each request sets `app.user_id`, `app.tenant_id` and `app.platform_staff` transaction-locally in one round trip. Row-level security policies read only these settings, so a pooled connection never carries one request's identity into the next.
- RLS is defence in depth, not authentication: route handlers check permissions first.
- Password hashes and MFA secrets cannot be read by the runtime role; narrow `SECURITY DEFINER` functions return one account at a time for sign-in.
- Logs and audit records never contain passwords, tokens, MFA codes or secret values.

See `docs/decisions.md` for decisions and known limitations.
