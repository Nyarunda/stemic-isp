# Hotspot and customer-side feature backlog

Status: **backlog, not a commitment.** The owner decides priority and order.
Nothing here is implemented by this document. No migration, route or screen
changes. Source: a feature review of a reference ISP billing product's hotspot
plans screen (ideas only, not its design or branding), checked against this
repository at main `3074a50`.

## Why this exists

Stemic sells internet and hotspot time. The risks that cost money are free
access (revenue leakage), paid customers wrongly cut off, and support load.
The items below are the customer- and operator-facing features most likely to
matter for the OxyWiFi pilot. Router-changing items depend on the rung 3 lab
and the privileged executor design and must not be built before them.

## Status key

- **Built**: present in main.
- **Partial**: some of it exists; the gap is stated.
- **Not seen**: no implementation found in backend, frontend or docs.
- **Blocked**: needs router mutation, which stays behind the lab and the
  privileged executor design (docs/phase-3d-privileged-executor-design.md).

## Backlog

| # | Feature | Why it matters | Status in Stemic | Depends on | Suggested priority |
|---|---|---|---|---|---|
| 1 | Anti-hotspotting (stop a purchased plan being re-shared through a second router) | Protects revenue on every hotspot sale | Not seen | Router mutation (Blocked) | High |
| 2 | Trial or free session | Converts new customers | Not seen | Router mutation (Blocked); abuse limits | High |
| 3 | Remembered devices (MAC-based re-login) | Customers do not re-enter a voucher each visit | Not seen | Router mutation (Blocked); privacy review | High |
| 4 | Captive portal (router login page) branding: logo, colours, background, templates | Customers judge the service by this page | Partial: customer self-service portal has name, theme, accent colour and notice; the router login page is not covered | Router mutation (Blocked) | Medium |
| 5 | Quick-create plans from templates (30 min, 2 h, 6 h, 12 h, 24 h, 1 week, 1 month) | Fast setup for a new ISP | Built: pass templates in the plans screen (durations). Check the template list covers the bundles above | None | Low |
| 6 | Duplicate plans to another router | Needed for a second site | Not seen; there is no plan-to-router link | Plan/router model; router mutation (Blocked) | Medium |
| 7 | Routers per plan and customers per plan on the plan table | Shows what actually sells | Partial: hotspot sales counts per plan exist; routers per plan not seen | Plan/router model | Medium |
| 8 | Reusable bandwidth profiles and burst | Change a speed once; smoother experience | Not seen (plans hold their own speeds, FUP and grace) | Plan model change | Low |
| 9 | Batch edit with bulk select and staged apply | Repricing and speed changes across plans | Partial: batch speed edit exists; bulk select and staged apply not confirmed | None | Low |
| 10 | Router and hotspot health tools | Fewer support calls | Partial: read-only router health observation exists | Surface it in the screen | Medium |
| 11 | Edit hotspot DNS name and WiFi (SSID and password) | Routine site changes | Not seen | Router mutation (Blocked) | Low |
| 12 | Safe "repair hotspot" (rebuild hotspot server, profile, address, pool, DHCP and NAT) | Recovery from a broken router config | Not seen | Router mutation (Blocked) | Medium |
| 13 | Customer tickets and escalation | Support workflow | Built (tickets, public support page, SLA, escalation, network incidents) | None | Medium |
| 14 | Expenditure tracking | ISP profit view | Not seen (the journal exists) | Journal | Low |
| 15 | Scheduling or calendar | Planned plan changes and maintenance | Not seen | None | Low |

Also confirm separately: live M-Pesa payments. The voucher voiding design lists
real M-Pesa as out of scope, so its status should be recorded.

## Design principles for router-changing items

These apply to items 1 to 3, 6, 11 and 12 and any other change on a live router:

1. **No one-click destructive rebuild.** The reference product's "Recreate
   Hotspot" removes and recreates the hotspot server, profile, address, pool,
   DHCP and NAT rules in one action. A mistake would drop every paying customer.
   Stemic's version must show a preview of the exact changes first.
2. **Reviewed, gated, reversible.** Changes go through the privileged executor
   and reconciliation design, with approval, an audit record and a rollback path.
3. **Fail closed.** Uncertain state means access stays closed, never open.
4. **No weak defaults.** Generate a random secret per router. Never ship a fixed
   value such as a shared MAC password.
5. **Prove it in the lab first.** Router-affecting behaviour is not built until
   the rung 3 lab evidence supports it.

## Out of scope

Copying another product's design or branding, and any router or production
change. Prioritization is the owner's decision.


## Update 2026-12-30: router blocks lifted for design and mock work

The owner lifted the block on router features for design and mock-only building (the independent security review still
comes before any real router is touched). Where each item stands now; see `docs/router-controls-build-plan.md`.

| # | Feature | Now |
|---|---|---|
| 1 | Anti-hotspotting | Typed change and feature built on the mock (one tagged TTL rule, added or removed; never touches rules Stemic did not add). |
| 2 | Trial or free session | Not a router write in Stemic's design: hotspot login goes through RADIUS, so a trial is a short pass that the authorize answer grants once per device. Needs abuse limits and a device rule. Next. |
| 3 | Remembered devices | Also RADIUS-side (MAC login in authorize, router set to log in by MAC). Needs the device-identifier privacy design first. Next after trials. |
| 4 | Captive portal branding on the router login page | Page builder, preview and download built (see `router-login-page-design.md`); the ISP uploads it by hand. Writing it to the router is not built (needs the lab review). |
| 6 | Duplicate plans to another router | Built as a record-only copy of plan offers (add-only, dry run first, retired plans skipped): `POST /api/routers/{id}/copy-plans` and a Copy plans dialog. Speeds reach the router through RADIUS, so no router change is needed; the hotspot itself on the second router is built by Repair hotspot. |
| 10 | Health tools | Built: read-only Health dialog on the Routers page (status, what to check first, last check and last good check, open incidents, write switch). Shows test data until a live reader exists. |
| 11 | Edit SSID | Rename and hide/show built on the mock. Password change deliberately not built until secrets handling for router Wi-Fi is designed. |
| 12 | Repair hotspot | Not started; keeps the preview-first rule above. |
| new | Sync address pool to hotspot user profiles | Built on the mock: reads the hotspot server's pool and points every profile at it, skipping those already right. |
| new | Change hotspot IP | Not started; preview-first like repair. |

## New-hotspot setup script (built, text only)
`POST /api/routers/{id}/hotspot-setup-script` (RoutersRead) and the "New hotspot: show a script" option in the Hotspot dialog
build a RouterOS script from the same typed pieces the repair feature uses. Text only: no router is contacted, nothing is
stored, no secret is included, names are validated so no line can be injected. The ISP backs up, reads and pastes it by hand.
Uploading login.html or running the script from Stemic stays blocked until the lab review.
