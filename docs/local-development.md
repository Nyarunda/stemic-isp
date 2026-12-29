# Local development

Status: steps taken from the repo. Anything not confirmed is marked "check in the code".
Do not use the sample passwords or the sample master key outside your own machine.

The API listens on **8787**, not 8080. `.env.example` sets `API_BIND=127.0.0.1:8787`. The frontend proxy in `frontend/vite.config.ts` targets `http://127.0.0.1:8787`. The README still says 8080. Ignore that.

`docs/phase-1c-invitations.md` also still says `API_BIND=127.0.0.1:8080` for manual invitations. Check in the code whether manual delivery still refuses a non-loopback bind, and use 8787 here.

## If the API will not start

A variable set in the PowerShell window beats `.env`. If the start-up log shows a value you did not write (for example `bind: "=127.0.0.1:8787"` with a stray `=`, which fails with "No such host is known"), run `$env:API_BIND`. If it prints something, clear it with `Remove-Item Env:API_BIND` and start again. The same applies to `DATABASE_URL`, `APP_ORIGIN` and any other setting.

## What you need

| Piece | Where |
|-------|--------|
| Git | either OS |
| Rust (rustup) | pinned toolchain installs on first cargo run |
| Node 22.12+ or 24 | frontend |
| PostgreSQL | Docker Desktop (Windows) or Docker / a local Postgres (Linux) |
| Optional | `scripts/check.sh` on Linux, macOS or WSL |

## First setup (Windows PowerShell, from the repo root)

```powershell
Copy-Item .env.example .env
docker compose up -d db
cargo run --bin isp-migrate

$env:ISP_ADMIN_PASSWORD = 'choose a long password'
cargo run --bin isp-migrate -- create-platform-admin --email you@stemic.co.ke --name "Your Name"
Remove-Item Env:ISP_ADMIN_PASSWORD

cargo run --bin isp-api
```

API: http://127.0.0.1:8787

Second terminal:

```powershell
npm ci --prefix frontend
npm run dev --prefix frontend
```

Frontend: http://127.0.0.1:5173

## First setup (Linux)

Same order, different shell:

```bash
cp .env.example .env
docker compose up -d db
cargo run --bin isp-migrate

export ISP_ADMIN_PASSWORD='choose a long password'
cargo run --bin isp-migrate -- create-platform-admin --email you@stemic.co.ke --name "Your Name"
unset ISP_ADMIN_PASSWORD

cargo run --bin isp-api
```

Second terminal: `npm ci --prefix frontend && npm run dev --prefix frontend`.

Postgres in Docker listens on **55432** (`.env.example`). The app role is `isp_app`. Migrations use `isp_migrator`. Neither is a superuser.

## Daily run

1. `docker compose up -d db` if it is not already up.
2. `cargo run --bin isp-migrate` only when new migrations landed.
3. `cargo run --bin isp-api`.
4. `npm run dev --prefix frontend`.

Sign in at http://127.0.0.1:5173. Set up two-step sign-in when asked. Owner, finance, and platform staff need it.

## Mock payments

Hotspot pretend-pay exists only when `PORTAL_MOCK_PAYMENTS=true`. It is not in `.env.example`. Leave it unset, or set it false, unless you are testing the portal. It must be false on any server with real cookies or a public address. Check in the code for the exact refusal rules.

## Manual invitations (local only)

Staff and the first ISP owner join by invitation. The recipient chooses the password. There is no administrator-created password.

For a machine with no mail relay, set `INVITATION_MANUAL_DELIVERY=true`. The docs say this is refused unless the bind is loopback, the origin is local, cookies are not secure, and no mail sender is configured. Keep `API_BIND=127.0.0.1:8787`, `APP_ORIGIN=http://127.0.0.1:5173`, `COOKIE_SECURE=false`.

Never set manual delivery on a server. See `docs/phase-1c-invitations.md`.

## Tests

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Integration tests need `TEST_DATABASE_URL` (as `isp_app`) and `TEST_MIGRATION_URL` (as `isp_migrator`). Without them they print skipping and pass. CI always sets them.

## Check in the code

- Answered: if `API_BIND` is unset the code binds `127.0.0.1:8080`; `.env.example` sets 8787, so copy it to `.env`.
- Whether manual delivery still hard-codes or checks the 8080 address.
- Exact `PORTAL_MOCK_PAYMENTS` refusal when cookies are secure.
- Linux package names if you run Postgres without Docker. The compose file is the path the README documents.
