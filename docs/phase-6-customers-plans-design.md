# Phase 6A: customers and service plans (design for approval)

Status: **design only. No code or migration in this PR.** The six open
questions were answered on 7 December 2026 (see "Decisions"). It follows the
billing rules already recorded in `docs/decisions.md` and does not change them.

## Purpose and scope

The platform can register routers and manage staff, but an ISP cannot yet
record who its customers are or what it sells. This increment adds exactly
that, and nothing that touches money or routers:

- **Included (6A):** customer records, service plans (PPPoE and hotspot), a
  per-ISP setup choosing which services it sells, staff screens and API,
  customer account numbers, audit.
- **Not included:** subscriptions and invoices (6B), M-Pesa payments (6C),
  hotspot vouchers and the customer portal (6D), RADIUS or router
  provisioning, SMS notices to customers. Creating a customer or plan never
  contacts a router, never charges anyone and never sends a message.

Migration 0015 (0014 is SMS verification). Schema version 15.

## Data model

All tables are tenant-owned: `tenant_id` first in every key, composite
foreign keys, RLS enabled and forced, policies on `isp.current_tenant_id()`,
column-level `UPDATE` grants, no `DELETE` grant. Same pattern as `routers`.

### `isp.service_settings` (setup-based)

One row per ISP, written by owner or admin. `pppoe_enabled` and
`hotspot_enabled` start **off**; the ISP turns on what it sells in a setup
screen. Plans of a disabled kind cannot be created, and existing ones stay
stored but are hidden in the UI and refuse new customers or sales in later
phases. Switching a service off never deletes anything. Later phases add
their own switches here (for example, customer SMS notices, which also stay
off until the ISP enables them and the platform has SMS turned on).

### `isp.service_plans`

| Column | Rule |
| --- | --- |
| `id` | uuid, primary key with `tenant_id` |
| `name` | 1–100 chars, unique per ISP among live plans (case-insensitive) |
| `kind` | `pppoe` or `hotspot` |
| `price_minor` | bigint ≥ 0, KES minor units (cents). Never a float |
| `period_months` | pppoe only: billing period in calendar months, 1–12 (see Decisions) |
| `duration_minutes` | hotspot only: purchased access time |
| `down_kbps`, `up_kbps` | integers 64 to 10,000,000 |
| `data_cap_mb` | optional; the Fair Use Policy (FUP) threshold per period |
| `fup_down_kbps`, `fup_up_kbps` | speed after the cap is reached; required when a cap is set, must be lower than the normal speed |
| `grace_days` | pppoe only: days after expiry before access is cut (0–30) |
| `grace_down_kbps`, `grace_up_kbps` | optional reduced speed during grace; empty means full speed |
| `revision`, `retired_at`, `created_by`, `created_at`, `updated_at` | as `routers` |

`CHECK` constraints enforce that pppoe plans have `period_months` and no
`duration_minutes`, hotspot plans the reverse, and that FUP and grace speeds
are lower than the plan speed. Grace is per plan, as decided; the ISP-wide
default is a setting that pre-fills new plans, not a runtime fallback.

**Price changes never rewrite history.** Editing a plan changes it for future
invoices only. 6B will copy the price and terms onto each invoice and
subscription period when it is created. A plan with live subscriptions can be
retired (no new sales) but not deleted; there is no delete.

### `isp.customers`

| Column | Rule |
| --- | --- |
| `id` | uuid, primary key with `tenant_id` |
| `account_number` | short numeric reference, unique per ISP (see below) |
| `name` | 1–120 chars |
| `phone` | E.164, as for staff; unique per ISP among live customers; required |
| `email` | optional |
| `site` | free text for the install location or area, ≤ 200 chars |
| `notes` | ≤ 1000 chars, staff only |
| `status` | `active`, `suspended` or `closed` |
| `revision`, `closed_at`, `created_by`, timestamps | as above |

Customers are **not** platform users. They have no login in 6A. A customer
phone number can equal a staff phone number without any link between them.

**Closing is not deleting.** A closed customer keeps the record for finance
and audit; the account number is never reused. A closed customer's phone may
be given to a new customer. Suspending changes only the status here; its
effect on service is 6B/6D.

### Account numbers

The M-Pesa Paybill account reference (6C) is the customer's account number,
which customers type on their phone. So it must be short, easy to key, and
safe against typos and guessing:

- 7 digits: a 6-digit sequence number per ISP plus a Luhn check digit, so a
  mistyped number is rejected rather than credited to the wrong customer.
- Sequence is a per-ISP counter row updated under a lock, like the
  WireGuard allocator, so numbers are unique and never reused, even under
  concurrent creates.
- Numbers start from a random offset per ISP, so they do not reveal how many
  customers an ISP has, and are not guessable by counting.

## Permissions

New: `customers.read`, `customers.manage`, `plans.read`, `plans.manage`.
Service setup uses the existing `tenant.manage`.

| Role | Customers | Plans | Service setup |
| --- | --- | --- | --- |
| owner, admin | read, write | read, write | change |
| finance | read | read | view |
| support | read | read | view |
| technician | read | read | view |
| viewer | read | read | view |

Only owner and admin write. Support, finance, technician and viewer are
read-only (decided 7 December 2026). Per-role changes later are a data change
to `role_permissions`, not a code change.

Customer names and phone numbers are personal data (Kenya Data Protection Act,
2019). Reads are tenant-scoped; list and detail views are audited only on
change, not on view (view auditing is a later decision). Platform staff have
no access to customers unless they hold an ISP membership. All writes recheck
membership under the tenant lock, as the router routes do. Changing a plan's
price or retiring it needs `plans.manage` and, for owner/finance roles that
require MFA, a verified MFA session as elsewhere.

## API (all under the selected ISP)

- `GET /api/plans`, `POST /api/plans`, `PATCH /api/plans/{id}`,
  `POST /api/plans/{id}/retire`
- `GET /api/customers?search=&status=&after=`, `POST /api/customers`,
  `GET /api/customers/{id}`, `PATCH /api/customers/{id}`,
  `POST /api/customers/{id}/suspend`, `/reactivate`, `/close`

Rules shared with the router routes: keyset pagination, bounded page size,
optimistic `revision` on every update (stale edit returns 409), strict input
validation in one place, audit rows without personal data beyond the customer
id (the customer's phone and name are not copied into audit details), and
errors that never reveal another ISP's data. Search by name, phone or
account number is exact-prefix on a bounded index, not a free-text scan.

## Frontend

Two screens: Plans (list, create, edit, retire) and Customers (list with
search and status filter, create, detail with edit and status actions). No
new dependencies; same components as the router inventory. Money is shown as
KES with two decimals and entered as a decimal string, converted to minor
units on the server, never with floats.

## Tests

- Migration: constraints reject mixed pppoe/hotspot fields, FUP above the
  plan speed, negative price, bad phone.
- RLS: ISP A cannot read, create, update or reference ISP B's plans or
  customers; two ISPs can have the same plan name, and phone.
- Account numbers: Luhn check, uniqueness under concurrent creates, never
  reused after close.
- Permissions per role (table above), MFA-required roles, stale revision,
  live-name and live-phone uniqueness with retired and closed rows.
- Audit rows exist for each change and carry no phone or name.
- Frontend type-check and build.

## What comes after (not decided here)

6B subscriptions and invoices: PPPoE period starts on the payment date, a
payment before expiry starts the next period when the current one ends,
grace per plan, hotspot time starting at payment, and every invoice posting to
the journal. 6C M-Pesa Paybill (mock only until you approve real payments).
6D vouchers and the customer portal.

## Decisions (answered 7 December 2026)

1. **PPPoE period: calendar month.** A period renews on the same day of the
   next month; a start on the 31st renews on the last day of shorter months
   and returns to the 31st afterwards (the anchor day is kept, not drifted).
   Plans store `period_months`. Rules for when a period starts are 6B.
2. **Customer identity: mobile number is enough.** No national ID or second
   contact is stored. The phone is required, in international form, and
   unique per ISP among live customers.
3. **Account number: 7 digits with a check digit**, as above.
4. **Erasure:** close the customer and blank name, phone, email, notes and
   site; keep the account number and financial links.
5. **Roles: only owner and admin write.** Everyone else reads.
6. **Hotspot plans are included now, and services are setup-based:** each ISP
   turns PPPoE and hotspot on or off in setup, as in `isp.service_settings`.

Still open for 6B (not needed to build 6A): what a customer pays when a
plan's price changes mid-period (the design keeps the old price until the
period ends), and whether suspended customers can still pay and renew.
