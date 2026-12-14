# Pilot runbook and acceptance matrix

For the one planned test run on your server and router. Nothing here has been run on hardware. The
test code proves the rules in a test database; this run proves the router, the network and the clock.

## Before you start
1. `Platform health`: nothing to look at except what you expect on a test server (pretend payments
   may be on for the lab; the page says so).
2. ISP `Go-live checklist`: setup items done, M-Pesa on **sandbox**, production still blocked.
3. Run the latest `isp-migrate`. Create the RADIUS token, install FreeRADIUS from
   `infrastructure/freeradius/`, add the router client with its own long shared secret.
4. Router page, **RADIUS settings preview**: read it, back up the router (`/system backup save`),
   paste it yourself on one test hotspot profile. The platform never changes the router.
5. Create: a one-minute hotspot plan, a voucher batch, a monthly plan with a data cap and slower
   speeds when the cap is reached, one customer with a network login.

## One test script (tick as you go)
| # | Do | Expect |
|---|---|---|
| 1 | Redeem a one-minute voucher; log in on phone A | Online; session ends by itself near 30 s early |
| 2 | Reconnect phone A before the end | Only the time left; end time does not move |
| 3 | Log in on phone B with the same code | Refused |
| 4 | Buy a pass on the portal (sandbox); show the WiFi code; log in | Online; time counts from payment |
| 5 | Monthly customer logs in over PPPoE | Online at plan speed |
| 6 | Use data past the cap | Speed drops to the slower plan, or refused if none |
| 7 | Suspend the customer | Not allowed at the next hourly re-check. Optional: save the disconnect target, start the API with `RADIUS_DISCONNECT_WORKER=1`, press disconnect: the session should end within seconds |
| 8 | Enable again | Allowed on next login |
| 9 | Stop the API, try a new login | Refused; a running session carries on until its timeout |
| 10 | Leave a redeemed voucher unused over 24 h | Refused |
| 11 | Reboot the router mid-session | Reconnect gets only the time left |
| 12 | A router with a wrong identity | Refused |
Write the result of each. Anything unexpected: stop and send it to me before changing code.

## Acceptance matrix (what is proved where)
| Rule | Proved by tests in | On hardware |
|---|---|---|
| Money: one sale per payment, ISP isolation, reports match books | `pilot_money`, `billing_*`, `financial_concurrency` | n/a |
| M-Pesa receipts, status check, settings | `mpesa_receipts`, `mpesa_settings`, `daraja_transport` | Sandbox only |
| Vouchers and agents | `agent_vouchers`, `voucher_voids` | Test 1 to 3 |
| Portal purchase and WiFi code | `hotspot_portal` | Test 4 |
| RADIUS for vouchers and portal passes | `radius_authorize` | Tests 1 to 4, 9 to 12 |
| Monthly customers, usage, data cap | `radius_monthly` | Tests 5 to 8 |
| Router identity mapping and settings preview | `radius_authorize` | Test 12 |
| Support tickets, escalation, outages | `tickets`, `ticket_sla`, `network_incidents` | n/a |
| Messages | `sms_notices`, `sms_reminders` | Sender not connected |
| Isolation between ISPs, platform access | `platform_*`, `trusted_proxies` | n/a |
| Go-live checklist and platform readiness | `readiness`, `platform_readiness` | n/a |

## Not covered by any of the above
Instant disconnect on a real router (code and tests exist; step 7 proves it), encrypted RADIUS, router writes, production M-Pesa, backups restored under
pressure (`operations.md`). Each is stated in `radius-integration.md` or `pilot-readiness.md`.
