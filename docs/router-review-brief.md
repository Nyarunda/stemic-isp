# Router review brief (for the reviewer)

Status: **draft, 2 Jan 2027.** Prepared by Claude for the owner. It is a map to the evidence, not a review and not an
authorisation. Nothing in the platform connects to a router today. Claude wrote the code, so Claude cannot be the
reviewer. The reviewer answers `docs/router-lab-security-review.md`; this page says where to look.

## What exists today (checked against the code on 2 Jan 2027)

| Area | State | Where |
|------|-------|-------|
| Router registration | Stores name, site, private management address, port, certificate fingerprint and an **encrypted** API login. Makes no connection. | `routes/routers.rs`, `secrets_store.rs`, `tests/` (router tests) |
| Tunnel key | Records the router's public key and hands out a tunnel address. Does not change the server's tunnel. | `routes/wireguard.rs` |
| Scripts and preview | Produce **text only** to paste by hand. The preview is read-only, labelled simulated, audited, and has no apply route. | `routeros/src/setup_script.rs`, `routes/router_setup_preview.rs`, `docs/router-setup-preview.md`, `tests/router_setup_preview.rs` |
| Write gate | `ROUTER_WRITES_ENABLED` (off) plus a per-router switch (off). No route applies a change. | `config.rs`, `routes/router_writes.rs` |
| Customer login (RADIUS) | Authorize and account endpoints. Every refusal is 401 by design. | `radius.rs`, `tests/radius_authorize.rs` |
| Disconnect worker | Off unless `RADIUS_DISCONNECT_WORKER=1`. | `radius_disconnect.rs`, `main.rs` |
| WireGuard agent | Separate program, dry-run by default, live only with an exact activation phrase. Not installed anywhere. | `backend/wg-agent`, `docs/wg-agent-build-plan.md`, `deploy/wg-agent/` |

## Not built (so nothing to review as running code)

- A worker that applies router changes. The typed job protocol (claims, leases, snapshots, idempotency) exists only as
  **design notes** in `docs/domain-types/` and `docs/phase-3d2b10-router-jobs-design.md`. Sections 2 to 4 of the
  checklist judge that design, not code.
- CoA-Request (code 43) and any change pushed to a router.

## The "basics" in `docs/decisions.md`, and where to check each

| Requirement | Evidence to inspect | Reviewer to confirm |
|-------------|---------------------|---------------------|
| Access control (roles) | `scripts/check-route-permissions.py`, `routes/*` permission checks, platform team and staff tests | A role without the permission gets 403; another ISP gets 404 |
| Two-step sign-in | Credentials and tunnel routes require it; remembered-device tests | Cannot be bypassed on router routes |
| Audit persistence | `audit.rs`; 50 route files call `audit::record`; tests read the audit table | No secret, address or name in audit details |
| Secret storage | `secrets_store.rs`, `ISP_MASTER_KEYS`; router login is write-only | Master key held off-server; a restore without it cannot open secrets |
| Command policy | Scripts are text only; no apply route; preview test counts zero job rows | No path from a click to a router |
| Transaction tests | `tests/financial_concurrency.rs`, `data_integrity.rs`, `pilot_money.rs` | Money paths are idempotent |
| Recovery | `docs/backup-restore-runbook.md`, `docs/operations.md`, `deploy/docker/backup.sh` | A restore was rehearsed once before go-live (not yet recorded) |

## Known gaps the reviewer should weigh

- The independent reviewer has not answered the checklist.
- A restore rehearsal has not been recorded.
- The applied-state reporter for the WireGuard agent is deliberately not built (`docs/wg-agent-reporting-gate.md`).
- The OxyWiFi router is a live production router. The authorisation template is written for a lab router first.
