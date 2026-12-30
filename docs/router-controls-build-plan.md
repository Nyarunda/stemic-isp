# Router controls: build plan (design and mock only)

Status: **plan for owner review.** Authorised by the owner in chat on 2026-12-30: design and mock only. The independent
lab security review still happens before any real router is touched. Nothing here is switched on, nothing connects to a
router, and no real credential is used.

This pulls together what earlier phase documents already settled (`phase-3d-privileged-executor-design.md`,
`phase-3d2b10-router-jobs-design.md`, `phase-3d2b12-hotspot-access-provisioning-design.md`,
`phase-3d2b14-hotspot-mock-entitlements.md`, `notes-radius-coa.md`) and puts the missing features in an order.
Where those documents are stricter than this one, they win.

## Rules that never change

- Typed operations only: no shell, no free-text router commands, no caller-chosen paths or interface names.
- Dry run is the default. A live write needs an operator switch, an approved host and a named router.
- One writer at a time per router (locks), fresh read before each write, no blind retries, no automatic resume.
- Every command is audited as type, router, count and outcome. Never credentials, secrets, voucher codes or MACs in the log.
- Fails closed: if the router, the database snapshot or a lock is uncertain, stop and change nothing.
- A kill switch that stops all writes at once, and a per-router "writes allowed" flag that defaults to off.
- TLS verification on, router pinned. Router credentials stay sealed.

## Features and what each needs

| Feature | Router action (typed) | Needs before real use | Mock slice |
|---|---|---|---|
| Disconnect a customer now | Remove one active hotspot or PPP session | Disconnect worker proven against a lab router | Worker exists; add a mock router that records the call |
| Suspend and reactivate | Disable or enable one secret or hotspot user | Executor, fencing evidence | Mock records disable/enable and refuses a wrong router |
| Plan speed change | Set one queue or profile limit | Executor; CoA-Request for live sessions | Mock queue table with before/after |
| Hotspot pass entitlement | Add one user with time and rate limit | Gates in phase 3d2b12/17 (fencing, native expiry) | Exists as database-only mock (schema 29) |
| Anti-hotspotting | Set TTL rule on the customer address list | Executor and a firewall design | Pure rule builder with tests |
| Trial sessions | Short time-limited hotspot user | Entitlement path above | Reuses entitlement mock |
| Remembered devices | Bind one MAC to one user | Device authentication design and key custody | Synthetic pseudonym only (as 3d2b14) |
| Edit SSID | Set one wireless name | Executor; per-router lock | Mock records the name; length and character rules tested |
| WireGuard peer add/remove | Fixed typed add/remove on the gateway | Namespace, ownership record, firewall isolation | Planner exists; mock process tests |
| Router setup status | Read-only checks | Read-only transport (exists) | Fixture responses |

## Build order (each a separate PR, mock only)

1. **Writes-allowed switch and kill switch.** A per-router flag (default off) and a global switch. Every later slice
   checks both. Tests prove nothing runs while either is off.
2. **Typed command layer.** One enum of allowed router commands with validated fields and a fixed rendering. Tests prove
   no field can inject a second command or reach another router or tenant.
3. **Mock router.** An in-memory router that applies those commands, can be told to fail, time out or answer late, and
   keeps a log. All later tests run against it.
4. **Executor skeleton.** Dry-run plan, locks, fresh read, apply one command, verify by reading again, audit, stop on
   doubt. Mock only. Includes the partial-failure and restart cases.
5. **Features one at a time on the mock**, in this order: disconnect, suspend/reactivate, plan speed, SSID,
   anti-hotspotting rule, trial pass, remembered device.
6. **Screens.** Router page shows the plan and the audit trail for each command; the switch is visible and clearly off.

## What stays blocked until the review

- Any connection to a real router for a write, including a test router.
- Enabling the per-router flag outside tests.
- CoA-Request over UDP to a real router.
- Real device identifiers (MAC) in storage.

## Decisions for the owner

1. Is the first real router a spare test router, or an OxyWiFi router? (Recommended: a spare one, off the customer network.)
2. Should a failed write ever retry on its own? (Recommended: no. A person re-runs it after reading the result.)
3. Who may switch writes on for a router: owner only, or owner and platform staff? (Recommended: owner only, with MFA.)
