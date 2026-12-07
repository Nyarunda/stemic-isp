# Phase 6A: customers and service plans (design for approval)

Status: **design only. No code or migration in this PR.** It asks for the
decisions in "Decisions needed" before anything is built. It follows the
billing rules already recorded in `docs/decisions.md` and does not change them.

## Purpose and scope

The platform can register routers and manage staff, but an ISP cannot yet
record who its customers are or what it sells. This increment adds exactly
that, and nothing that touches money or routers:

- **Included (6A):** customer records, service plans, staff screens and API,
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

### `isp.service_plans`

| Column | Rule |
| --- | --- |
| `id` | uuid, primary key with `tenant_id` |
| `name` | 1–100 chars, unique per ISP among live plans (case-insensitive) |
| `kind` | `pppoe` or `hotspot` |
| `price_minor` | bigint ≥ 0, KES minor units (cents). Never a float |
| `period_days` | pppoe only: billing period length in days (see decision 1) |
| `duration_minutes` | hotspot only: purchased access time |
| `down_kbps`, `up_kbps` | integers 64 to 10,000,000 |
| `data_cap_mb` | optional; the Fair Use Policy (FUP) threshold per period |
| `fup_down_kbps`, `fup_up_kbps` | speed after the cap is reached; required when a cap is set, must be lower than the normal speed |
| `grace_days` | pppoe only: days after expiry before access is cut (0–30) |
| `grace_down_kbps`, `grace_up_kbps` | optional reduced speed during grace; empty means full speed |
| `revision`, `retired_at`, `created_by`, `created_at`, `updated_at` | as `routers` |

`CHECK` constraints enforce that pppoe plans have `period_days` and no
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

| Role | Customers | Plans |
| --- | --- | --- |
| owner, admin | read, manage | read, manage |
| finance | read | read |
| support | read, manage | read |
| technician | read | read |
| viewer | read | read |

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

## Decisions needed

1. **PPPoE period length:** calendar month (renews on the same day each month,
   short months handled) or a fixed number of days (30)? The design allows
   `period_days` either way; calendar month needs a different column. Which
   do your customers expect?
2. **Customer identity:** is a phone number required and unique per ISP
   enough, or does OxyWiFi need a national ID number or a second contact?
   The design stores no ID number (data minimisation); say if you need one.
3. **Account number format:** 7 digits with check digit as above, or do you
   want a prefix per ISP, or a format the ISP chooses?
4. **Customer deletion:** the design never deletes, only closes. If a person
   asks for erasure, we anonymise name, phone, email, notes and site on the
   closed record and keep the account number and financial links. Acceptable?
5. **Roles:** support can create and edit customers but not plans, finance can
   read but not edit customers. Right for OxyWiFi?
6. **Hotspot plans in 6A:** include now (they are only definitions) or only
   PPPoE first? Including them costs nothing and avoids a later migration.
