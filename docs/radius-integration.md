# Roadmap 20: RADIUS authorization for hotspot passes

Status: built and tested against a database only. Nothing here has been run
against a RADIUS server or a router. Live work waits for the owner's own test.

## What was built
- `POST /api/internal/radius/authorize`: the one question FreeRADIUS asks per hotspot login. It exists only when `RADIUS_AUTH_TOKEN` (32+ characters) is set; without it the route returns 404. With it, only a caller holding the token is heard; every other caller, every bad input and every refusal get the same 401.
- Migration 0044, `hotspot_access_grants`: one write-once row per pass: the first device (a keyed pseudonym of its address, never the address), the start and the fixed end. It can never be updated or deleted.
- `radius.rs`: the rules as plain functions with unit tests.
- `infrastructure/freeradius/`: templates for the server and a reference of the router side. Nothing installs or starts them.

## Slice 2 (same PR): codes for paid portal orders, and plan speeds
- Migration 0045 `hotspot_access_codes`. After paying, the portal shows a "Show my WiFi code" button. `POST /api/public/portal/{slug}/orders/{id}/access-code` gives a fresh code (only its keyed hash is stored). Asking again replaces it, up to 5 times, and only until the pass is first used; after first use the code can no longer change. Unpaid or foreign orders get 404.
- The authorization answer now also carries `Mikrotik-Rate-Limit` as `up/down` from the plan.
- A lost code after first use cannot be shown again (only a hash is kept); the ISP would have to deal with that case by hand. A staff re-issue tool is not built.

## Slice 3 (roadmap 21): monthly customers, usage and the clock rule
- **Monthly (PPPoE) customers.** Staff press "issue secret" for a customer (`POST /api/customers/{id}/access-secret`, owners and admins). The user name is the seven-digit account number; the secret is shown once and only its keyed hash is kept; issuing again replaces it. Migration 0046.
- **Enable and suspend with no router command.** A login is accepted only when the existing billing rule (`isp.access_intent`) says `full` or `grace`: customer active, a paid period running, or inside the plan's grace days. Suspending a customer, a payment reversal, or a period running out stops the next login. Every answer carries Session-Timeout (at most one hour, sooner near the end of the paid period), so a session already running is re-checked at least hourly and cut by the router itself when the answer changes.
- **Speeds.** The period's own speeds (snapshotted when it was paid) are sent as `Mikrotik-Rate-Limit` up/down; grace uses the plan's grace speeds, or full speed if none are set.
- **Data cap (FUP).** `POST /api/internal/radius/account` (FreeRADIUS accounting) stores the latest counters per session; they only go up and a closed session never reopens. Usage in the current period is the sum of the customer's sessions since the period started (decimal megabytes). At the cap the customer gets the plan's slower FUP speeds at the next login or hourly re-check. A cap with no slower speeds is a hard stop. A running session is slowed at its next re-check, not instantly (instant change needs a RADIUS change-of-authorisation message to the router, which is not built).
- **Clock rule (resolves a conflict in the docs).** Pre-printed vouchers start at the first login. Portal purchases start at payment (as `decisions.md` says), and if the first login is late up to 15 minutes of delay is given back. A pass left unused for hours has therefore already run out. Change `ADD_BACK_MINUTES` in `radius.rs` if you want a different cap.

## The rules (hotspot passes)
1. Login uses the voucher code as user name and password. Only a redeemed voucher with a pass counts; the code is checked by its keyed hash, per ISP.
2. The first accepted login starts the clock: end = start + the minutes that were bought. The answer is Session-Timeout, cut by 30 seconds so the router always stops first.
3. A later login by the same device gets only what is left. The stored end never moves, so reconnecting cannot reset or extend time.
4. A pass belongs to the first device that used it (the address the router reports over RADIUS, not anything a browser says). Another device is refused.
5. A pass not first used within 24 hours of redemption is lost.
6. The ISP comes from the router's NAS-Identifier, `stemic-<ISP id>-<router id>`, and that router must exist, belong to that ISP and not be retired. A paused or closed ISP is refused. The router page's "RADIUS settings preview" (`GET /api/routers/{id}/radius-preview`) prints the exact identity.
7. Ten wrong tries from one device in ten minutes and that device is refused for a while. Attempts store the device pseudonym only, never codes.
8. If the API, database or token is unavailable the answer is a refusal. There is no fallback grant. A running session ends on its own at the router when its timeout runs out.

## Not built or not proven (stated plainly)
- **Instant mid-session change.** Built, off by default, never run against a router. `POST /api/customers/{id}/disconnect`
  queues a Disconnect-Request for the customer's open sessions. An owner saves where to send it with
  `PUT /api/routers/{id}/disconnect-target` (IPv4 address, port 3799, a shared secret sealed like a router login;
  needs router credentials permission and MFA). The sender only runs if you start the API with
  `RADIUS_DISCONNECT_WORKER=1`; it sends one signed UDP packet to the saved address, accepts only a correctly signed
  reply, retries a lost reply up to 3 times and records the result (acked, refused, failed, no target). On the router,
  enable incoming RADIUS (`/radius incoming set accept=yes`) and allow UDP 3799 from the server only. Until you have
  tested it on your router, treat the hourly re-check as the only guaranteed cut-off.
- **Router mapping.** Done: the NAS identifier must name a live router of that ISP. A router that knows another
  ISP's identifier could still claim it; per-router shared secrets in `clients.conf` close that, and the owner
  sets them on the server.
- **RadSec.** `infrastructure/freeradius/radsec-site.example` is a configuration template only (see its header).
  Not tested; the default remains plain RADIUS over the private WireGuard link.
- **Router writes.** The code that changes a router (hotspot provisioning, WireGuard peers, firewall isolation)
  stays off, waiting for the independent lab security review and the owner's authorisation. RADIUS does not
  need it. What exists is a preview: text for you to read and paste yourself. The platform never applies it.
- **Hardware proof.** Nothing here has run on real hardware. Use `pilot-runbook.md` for one planned test run.

## Test plan for your server and router (later)
1. Create the API token, install FreeRADIUS from the templates, add one router client.
2. Router side per the reference file, on one test hotspot profile only.
3. Redeem a one-minute voucher, log in, confirm Session-Timeout (about 30 seconds) and cut-off.
4. Reconnect: only the remaining time. Another phone: refused. Stop the API: new logins refused, no new access.
5. Check the 24-hour rule and a reboot of the router.

## Free trial (schema 68)
The owner turns the trial on under Hotspot portal, Free trial (off by default): length 2 to 30 minutes, speeds, and a
limit on new trials per 24 hours. The router's login page must offer a button that sends the user name and password
`trial`; the authorize answer then grants one short session at the trial speed. Each device gets one trial, ever (the
same keyed pseudonym passes use, never an address); a reconnect inside the trial gets only what is left; after it,
nothing. The daily limit stops only new trials. The audit records that a trial started and the settings, never a
device or address. Known weakness: a phone that randomises its address for each network can look like a new device, so
the daily limit is the real cap. Setting up the login page button is a router-side step and is not done by Stemic.

## Remembered devices (schema 69)
Off by default. The owner turns it on under Hotspot portal, Remembered devices, and picks the days (default 30, 1 to
90). After a guest logs in with a pass code (voucher or paid portal pass), their device is remembered by the same keyed
pseudonym passes use, never the address. Later the router can send the device's own address as the user name (17
characters, for example `AA:BB:CC:00:11:22`, and it must match the address the router reports); authorize then answers
only while that device's pass still has time, with the time left and the plan speed. It never gives time back, never
accepts another device or another ISP's router, and turning it off stops reconnects at once. Staff can forget every
remembered device; the audit holds the count only. Only a pass login refreshes the memory. The router's login page must
log in by device address (a router-side step Stemic does not do).
