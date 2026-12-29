# OxyWiFi pilot test script

Status: test script for the planned OxyWiFi pilot. Not a commitment to change code.
Tick each step. Write the actual result. Stop and report anything unexpected before changing code.
Pairs with `docs/pilot-runbook.md`. This script is organised by role.

## Before anyone starts

- Platform health shows only what you expect on the test server.
- ISP go-live checklist is done. M-Pesa is on sandbox. Production is blocked.
- Latest `isp-migrate` has been run.
- FreeRADIUS is installed from `infrastructure/freeradius/` with the RADIUS token.
- One test hotspot profile has the RADIUS settings pasted by hand. The platform never writes the router.
- Router backup saved (`/system backup save`).
- Created: a one-minute hotspot plan, a voucher batch, a monthly plan with a data cap, one customer with a network login.

Pass means: the expected result happened, money was not double-credited, and no other ISP's data was visible.

## 1. Platform admin

| # | Click / do | You should see | Pass |
|---|------------|----------------|------|
| 1.1 | Sign in as platform admin; complete two-step sign-in | Dashboard or platform overview; MFA required | |
| 1.2 | Open ISP organisations; create or open OxyWiFi | Tenant row with status active | |
| 1.3 | Invite the ISP owner | Invitation recorded; delivery status shown | |
| 1.4 | Open Platform health | No unexpected errors; mock-pay flag visible if on | |
| 1.5 | Confirm you cannot see another ISP's customers without acting as that tenant | Empty or only the selected ISP | |

## 2. Support (platform or ISP)

| # | Click / do | You should see | Pass |
|---|------------|----------------|------|
| 2.1 | Open Support tickets | List loads; empty is fine | |
| 2.2 | Open a ticket from a customer (or create a test one if the role allows) | Thread, status, SLA state | |
| 2.3 | Reply and change status | Reply saved; audit row written | |
| 2.4 | Open Network incidents | Incidents for routers you can read, or empty | |
| 2.5 | Confirm you cannot post a journal entry or change billing settings | Denied or the control is absent | |

## 3. ISP owner

| # | Click / do | You should see | Pass |
|---|------------|----------------|------|
| 3.1 | Accept the invitation; set your own password; complete MFA | Signed in as owner of OxyWiFi | |
| 3.2 | Open Go-live checklist | Setup items; M-Pesa sandbox; production blocked | |
| 3.3 | Open Plans; confirm the one-minute and monthly plans | Plans listed with price and cap | |
| 3.4 | Open Customers; open the test customer | Account, plan, network login | |
| 3.5 | Open Agents and vouchers; confirm a batch | Codes listed; unused | |
| 3.6 | Open M-Pesa receipts (sandbox) | Settings or empty receipts; no production shortcode active | |
| 3.7 | Open Staff and roles; invite one agent | Invitation recorded | |
| 3.8 | Open Journal | Entries for any test payments; balanced | |
| 3.9 | Open Audit log | Your actions appear; no secrets or passwords | |

## 4. Agent

| # | Click / do | You should see | Pass |
|---|------------|----------------|------|
| 4.1 | Accept invitation; sign in | Agent home; no owner-only pages | |
| 4.2 | Open vouchers you are allowed to sell | Batch or empty; cannot see other ISPs | |
| 4.3 | Redeem or sell one voucher as the script allows | One code marked used; journal or sale recorded once | |
| 4.4 | Try the same code again | Refused or already used | |
| 4.5 | Confirm you cannot change plans, staff, or M-Pesa settings | Denied or absent | |

## 5. Customer (hotspot and monthly)

| # | Click / do | You should see | Pass |
|---|------------|----------------|------|
| 5.1 | On phone A, redeem the one-minute voucher and log in | Online; session ends by itself near 30 s early | |
| 5.2 | Reconnect phone A before the end | Only the time left; end time does not move | |
| 5.3 | Log in on phone B with the same code (devices per pass left at 1) | Refused | |
| 5.3b | Set devices per pass to 2 on the portal settings page; log in on phone B | Online with the same end time as phone A; a third phone is refused | |
| 5.4 | Buy a pass on the portal (sandbox); show the Wi-Fi code; log in | Online; time counts from payment | |
| 5.5 | Monthly customer logs in over PPPoE | Online at plan speed | |
| 5.6 | Use data past the cap | Speed drops to the slower plan, or refused if none | |
| 5.7 | Owner suspends the customer | Not allowed at the next hourly re-check | |
| 5.8 | Owner enables again | Allowed on next login | |
| 5.9 | Stop the API; try a new login | Refused; a running session carries on until its timeout | |
| 5.10 | Leave a redeemed voucher unused over 24 h | Refused | |
| 5.11 | Reboot the router mid-session | Reconnect gets only the time left | |
| 5.12 | A router with a wrong identity | Refused | |

## 6. New features (added after the first script)

| # | Click / do | You should see | Pass |
|---|------------|----------------|------|
| 6.1 | Owner: SMS campaigns, add a template, send a campaign to a group of 2 test numbers | Campaign listed with 2 texts queued; sent between 8am and 8pm; an opted-out number is skipped | |
| 6.2 | Platform: ISP page, SMS credits: add 2, turn counting on; send 3 test texts | Two sent, third skipped as "no credits"; ISP sees credits left drop | |
| 6.3 | Platform: set an ISP to "your provider" (server has the platform login set) | Texts send through the platform login; counting turns on | |
| 6.4 | Customers, Import from CSV: check a file with one bad row, then a good file | Bad row listed by number, nobody added; good file adds all; same file again adds nobody | |
| 6.5 | Online now: end a hotspot session; block a device and try again | Session ends; device refused at next login | |
| 6.6 | Portal settings: set an advert image (https only) | Advert shows on the hotspot page | |
| 6.7 | With every router showing unreachable, open the hotspot page | Purchases paused with a notice; voucher codes still work | |
| 6.8 | Same outage with an ISP support number and SMS on | One text when down, one when back | |
| 6.9 | Platform: add the ISP's web address (name.base-domain) | Address listed; works only once ADMIN_HOST/SUPPORT_HOST are set | |

## Optional (only if the disconnect worker is deliberately on)

| # | Click / do | You should see | Pass |
|---|------------|----------------|------|
| O.1 | Save the disconnect target; start the API with `RADIUS_DISCONNECT_WORKER=1`; press End session | Session ends within seconds; outcome acked | |

Do not leave the worker on after the test.

## What is not in this script

- Production M-Pesa.
- Router writes (hotspot setup, WireGuard, firewall).
- Live RadSec or CoA.
- SMS credits purchase.

Write the result of each row. Anything unexpected: stop and report it before changing code.
