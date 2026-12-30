# FreeRADIUS single-router test (read-only side)

Status: **runbook for you to run, not run by Claude.** Written from the templates in `infrastructure/freeradius/` and
`docs/radius-integration.md`. Nothing here is automated. Do it on a test machine and one test router, never on a router
that carries paying customers, and only after you have decided the lab freeze allows it.

Stemic only answers questions here: "may this login in, and with what speed and time?" and "here are the usage counters".
Stemic never writes to the router in this test. The router changes in step 5 are yours to make and approve.

## What you need

- The Stemic API running with a database at the latest schema, and a test ISP with one router registered
  (Routers, add a router) and one plan.
- A test customer with an active monthly subscription, and one unused voucher code for a hotspot plan.
- A machine with FreeRADIUS 3.x that can reach the API on loopback or a private address.
- One test router that can reach that machine over a private link (WireGuard), never the open internet.

## Steps

1. **Token.** Make a random token of at least 32 characters. Put it in the API environment as `RADIUS_AUTH_TOKEN` and restart
   the API. Until it is set, the API refuses every RADIUS call. Do not paste the token into chat, tickets or git.
2. **FreeRADIUS files.** Copy the templates: the `rest` module to `mods-available/stemic_rest` (enable it), the site to
   `sites-available/stemic` (enable it), and one block per router into `clients.conf`, each with its own long secret.
   Put the same token into the `Authorization` header of the `rest` module.
3. **Router identity.** On the router's page in Stemic, open the RADIUS preview. It shows the exact NAS-Identifier to use.
   The router must send that name or the API answers "not found".
4. **Ask without a router.** From the FreeRADIUS machine, run `radtest` (or `curl` to `/api/internal/radius/authorize`)
   with the test customer's username, then with the voucher code as both user name and password.
5. **Connect the router (your approval).** Follow `infrastructure/freeradius/mikrotik-hotspot.rsc.example` as a reference:
   RADIUS server, hotspot profile using RADIUS, interim updates, identity set to the NAS-Identifier. Make the changes
   yourself and note each one so you can undo it.
6. **Real login.** Connect one phone to the test hotspot and log in with the voucher.

## What you should see

| Step | Expected |
|------|----------|
| 4, monthly customer, paid up | Accept with a rate limit and a Session-Timeout of at most one hour. |
| 4, suspended customer | Reject. |
| 4, unknown NAS-Identifier | Reject, and nothing for another ISP is visible. |
| 4, wrong token | The API answers 401, FreeRADIUS rejects. |
| 4, API stopped | FreeRADIUS rejects. There is no local fallback. |
| 6, voucher | Accept; Session-Timeout equals the time left on the pass. Reusing the voucher on a second device follows the plan's devices-per-pass setting. |
| After a minute | Online now lists the session; counters grow in the usage bar. |
| End session (Online now) | A disconnect row is queued. Nothing is sent unless `RADIUS_DISCONNECT_WORKER=1` and a disconnect target is set on the router. |

## What to send back

Send what failed and the step number. Include: the HTTP status and the `error` text from the API, the relevant
FreeRADIUS debug lines (`freeradius -X`) **with the secret, token, passwords and voucher codes blanked out**, and the
router's log line for the login. Never send the token, a router secret, a password or a voucher code.

## Undo

Remove the RADIUS server and hotspot profile change on the router, stop FreeRADIUS, unset `RADIUS_AUTH_TOKEN` and restart
the API (the endpoint then refuses everything). No Stemic data needs reverting; sessions and counters are only records.

## Not covered

Changing speed or plan mid-session (CoA-Request), RadSec, and anything that makes Stemic write to a router. Those stay
unbuilt until the independent lab security review and your written authorisation.
