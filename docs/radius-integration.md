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

## The rules
1. Login uses the voucher code as user name and password. Only a redeemed voucher with a pass counts; the code is checked by its keyed hash, per ISP.
2. The first accepted login starts the clock: end = start + the minutes that were bought. The answer is Session-Timeout, cut by 30 seconds so the router always stops first.
3. A later login by the same device gets only what is left. The stored end never moves, so reconnecting cannot reset or extend time.
4. A pass belongs to the first device that used it (the address the router reports over RADIUS, not anything a browser says). Another device is refused.
5. A pass not first used within 24 hours of redemption is lost.
6. The ISP comes from the router's NAS-Identifier, `stemic-<ISP id>`. A paused or closed ISP is refused.
7. Ten wrong tries from one device in ten minutes and that device is refused for a while. Attempts store the device pseudonym only, never codes.
8. If the API, database or token is unavailable the answer is a refusal. There is no fallback grant. A running session ends on its own at the router when its timeout runs out.

## Not built yet (stated plainly)
- Accounting (Acct-Session-Time and data used) is not read; the timeout is the only limit enforced.
- Router-to-ISP mapping is by NAS-Identifier only. A router that lies about its identifier could try another ISP's codes; it still needs a valid code and the first-device rule. Per-router client secrets (see the clients template) and later a router table lookup close this.
- RadSec (encrypted RADIUS) between router and server; today's templates use plain RADIUS over the private WireGuard link.
- Proof on real hardware: bounded delay, clock and reboot behaviour, cutoff of an existing session, and no bypass by reconnecting. These are the tests you will run on your server and router. This code makes none of those claims.

## Test plan for your server and router (later)
1. Create the API token, install FreeRADIUS from the templates, add one router client.
2. Router side per the reference file, on one test hotspot profile only.
3. Redeem a one-minute voucher, log in, confirm Session-Timeout (about 30 seconds) and cut-off.
4. Reconnect: only the remaining time. Another phone: refused. Stop the API: new logins refused, no new access.
5. Check the 24-hour rule and a reboot of the router.
