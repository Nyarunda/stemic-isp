# Phase 6B: subscriptions, invoices, wallet (design for approval)

Status: design only. No code, no migration, no money, no router contact.
Builds on 6A (customers, plans, service setup, merged) and the existing
journal (migration 0005). Migration number: **0017** (0016 is reserved for
network infrastructure). Schema version 17.

## Rules this design implements (from the owner, 7 December 2026)

1. A customer keeps the price they subscribed at until the current period ends. A new price applies at renewal. Every period and invoice stores a snapshot of the terms it was sold under.
2. Suspended customers can pay and renew.
3. A payment-related suspension lifts automatically once the customer has paid enough. Administrative and security suspensions lift only with an authorised staff decision.
4. PPPoE: renewing before expiry extends from the current expiry; renewing after expiry starts on the payment date.
5. Partial payments and overpayments are kept in the customer's wallet.
6. Financial, subscription and network states are separate and never overwrite each other.
7. Everything posts through the existing journal, atomically, with payment idempotency.

## Scope

In 6B: PPPoE subscriptions, periods, invoices, wallet, manual payments
(cash or other, entered by staff), the journal postings, the expiry/grace
clock and the access intent it produces. Out of 6B: M-Pesa (6C, mock only),
hotspot purchases, vouchers and the portal (6D), router actions (Phase 5;
6B only states what access *should* be). Hotspot rules are written here so
6D reuses the same payment and posting path.

## Three independent states

| State | Answers | Source | Stored? |
|---|---|---|---|
| Financial | Does the customer owe anything? | invoices and wallet | Derived: `paid_up`, `invoice_open`, `overdue`; wallet balance is stored |
| Subscription | Is a paid period running? | period dates | Facts stored (`starts_at`, `ends_at`); label derived: `active`, `grace`, `expired`, `none` |
| Network | Is the service provisioned and is the customer connected? | Phases 3 to 5 | Not owned by 6B |

Customer `status` (active, suspended, closed from 6A) is a fourth, human
decision, shown separately. None of these writes another. In particular a
payment never changes network state directly: it changes the subscription,
which changes the **access intent**, which Phase 5 applies and reports back
(paid, provisioned and connected stay distinct, per decisions.md).

Access intent is computed in one place, `isp.access_intent(customer)`:

1. customer closed or suspended → `blocked`
2. period running → `full`
3. past the end but within the plan's grace days → `grace` (plan's reduced speeds, or full if none set)
4. otherwise → `blocked`

## Suspensions (rule 3)

`isp.customers` gains `suspension_kind` (`payment`, `administrative`,
`security`; required when suspended, null otherwise), `suspended_at`,
`suspended_by` (null when the system did it) and a short `suspension_reason`.

- **Payment** suspension: set by the system only if the ISP turns on
  auto-suspend (`service_settings.auto_suspend_days`, null = off, the default)
  and the customer is that many days past the end of grace. The system lifts it
  inside the payment transaction when the period is paid for. No staff step.
- **Administrative** suspension (staff choice, e.g. abuse, dispute): lifted by owner or admin with a reason.
- **Security** suspension (fraud, compromised account): lifted by the **owner** only, with a reason. Recorded with the actor in the audit log.
- Payment never lifts an administrative or security suspension. The customer can still pay and the period is bought, but access stays `blocked` until staff lift it. The screen says so.
- Closing stays final (6A).

## Data model (migration 0017)

All tables have `tenant_id`, composite foreign keys, forced RLS, column-level
grants and no DELETE, as in 6A. Amounts are integer minor units, KES.

- `isp.subscriptions`: one live PPPoE subscription per customer. Columns: `plan_id`, `status` (`active`, `cancelled`), `anchor_day` (1 to 31, day of month the periods renew on), `next_plan_id` (a plan change waiting for renewal), `revision`, `created_by`. A plan **change** applies at the next renewal (rule 1); an immediate change is not offered in 6B.
- `isp.subscription_periods`: append-only. `subscription_id`, `starts_at`, `ends_at`, and the **snapshot**: `plan_id`, `plan_revision`, `price_minor`, speeds, FUP values, `grace_days`, grace speeds. Never updated. Period boundaries come from the rule below, never from client input.
- `isp.invoices`: `invoice_number` (per-ISP counter like account numbers, e.g. `INV-000123`, never reused, issued numbers kept when voided), `customer_id`, `subscription_id`, `period_start`, `period_end`, `status` (`open`, `paid`, `void`), `amount_minor` and `description` (snapshot, so a later price change does not alter it), `due_at`, `paid_at`, `voided_at/by/reason`, `period_id` (set when paid).
- `isp.payments`: one row per money received. `customer_id`, `amount_minor` (> 0), `method` (`cash`, `mpesa`, `bank`, `other`), `external_ref` (receipt number; null for cash), `idempotency_key`, `received_at`, `recorded_by`, `journal_entry_id`, `reversed_by_entry_id`. Unique `(tenant_id, idempotency_key)` and unique `(tenant_id, method, external_ref)` where `external_ref` is not null.
- `isp.wallets`: one row per customer, `balance_minor` with `CHECK (balance_minor >= 0)`, `revision`. Changed only inside the payment, allocation and adjustment functions below.
- `isp.wallet_movements`: append-only, immutable (same trigger as the journal). `kind` (`payment`, `invoice_settlement`, `adjustment`, `reversal`), signed `amount_minor`, `balance_after_minor`, links to the payment, invoice or journal entry. This is the customer-level ledger; the journal holds the totals.
- `isp.service_settings` gains `invoice_lead_days` (default 5) and `auto_suspend_days` (default null).
- Seeded accounts per ISP through `isp.ensure_billing_accounts(tenant)`, idempotent: `1010 Cash`, `1020 M-Pesa`, `1030 Bank` (assets), `2100 Customer wallets` (liability), `4100 Subscription revenue` (income), `4900 Adjustments` (expense). A migration backfills existing ISPs; tenant creation calls it.

## Period rule (rules 1 and 4)

Calendar month, anchor day kept (6A decision). For a plan with `period_months = n`:

- **First period / renewal after expiry:** `starts_at` = payment time, `anchor_day` = that day (capped to the month length when it renews), `ends_at` = start plus n months at the anchor.
- **Early renewal** (paid while a period is still running): `starts_at` = the current `ends_at`. The customer loses no days.
- **More than one period prepaid:** allowed. A period starts when the previous one ends; the wallet pays invoices oldest first, so paying several months at once extends several periods.
- **Price:** the new period takes the plan's price **at the moment its invoice is issued**, and the invoice stores it. A running period is never repriced.

Time is stored as `timestamptz` and the month arithmetic is done in
`Africa/Nairobi` for OxyWiFi (a per-ISP time-zone setting; default Nairobi).

## Invoices

- The first invoice is issued when the subscription is created.
- Afterwards `invoice_lead_days` before a period ends, the clock issues the next invoice (one per period, enforced by a unique key `(subscription_id, period_start)`, so a repeated tick cannot create two).
- An invoice is a demand, not income: revenue is recognised when it is paid (below). Staff may **void** an open invoice with a reason; a paid invoice is corrected by reversing the payment, not by voiding.
- Plan retired or customer closed: open invoices are voided by the same transaction.

## Money flow (rules 5 and 7)

One rule for every payment, partial, exact or over: **money goes into the wallet first, then settles invoices.**

`isp.record_payment(...)` runs in one transaction:

1. Take the customer's wallet row `FOR UPDATE` (serialises everything for that customer).
2. Insert the `payments` row. A repeated idempotency key or receipt returns the original result with `created = false` and writes nothing.
3. Journal entry: **Dr** Cash/M-Pesa/Bank, **Cr** Customer wallets. Key `payment:{payment_id}`.
4. Wallet movement (`payment`), balance up.
5. Settle: while the oldest open invoice is `<=` the balance, take it. Journal entry: **Dr** Customer wallets, **Cr** Subscription revenue (key `settle:{invoice_id}`), movement `invoice_settlement`, invoice `paid`, create the period (rule above).
6. An invoice is never part-paid. A partial payment stays in the wallet and the invoice stays open; the screen shows "KES 400 in wallet, KES 600 still needed".
7. If the customer's suspension is `payment` and the current period is now paid, lift it.
8. Outbox event `billing.access_changed` with the customer id and new intent, same transaction.

Commit publishes all of it or none (the journal's deferred balance trigger
is already the backstop). Retrying a payment, whether the client retried, a
worker re-ran or M-Pesa called back twice, is safe because of the two unique
keys. The client supplies the idempotency key; the server rejects a reused key
with a different amount or customer (409), using the journal's fingerprint
approach.

Staff adjustments (goodwill credit, correction): `isp.adjust_wallet`, owner or
finance, reason required, one journal entry against `Adjustments`, audited.

**Reversal** (wrong amount, bounced payment): reverses the payment's journal
entry and wallet movements using the journal's reversal rule (once only). If
the money was already used to pay an invoice, the settlement is reversed too
and the period it created is closed at the reversal time; access follows the
new intent. Needs `billing.reverse`; the screen shows exactly what will be
undone before confirming.

## Clock (expiry and invoices)

A background tick (every minute, `system_worker` scope, never request input)
(a) issues invoices that are due, (b) emits `billing.access_changed` when a
period ends or grace ends, (c) applies auto-suspend if on. It is idempotent
and safe to run on two instances: it claims rows with `FOR UPDATE SKIP LOCKED`
and each transition is guarded by a unique key. Loss of the tick delays
access changes; it can never charge or credit anyone.

## Permissions

New: `invoices.read`, `billing.read`, `billing.manage` (record payments,
void invoices, change a subscription), `billing.reverse` (reverse payments,
wallet adjustments). `ALL` grows by 4 (22). Proposed roles:

| Role | read | manage | reverse |
|---|---|---|---|
| owner | yes | yes | yes |
| admin | yes | yes | no |
| finance | yes | yes | yes |
| support, technician, viewer | yes (support: customer balance only) | no | no |

Owner and finance already require MFA; writes use
`revalidate_tenant_mutation(... true)` as in 6A. Lifting a **security**
suspension needs the owner.

## API

- `POST /api/customers/{id}/subscription` (create), `PATCH ...` (plan change at renewal, cancel)
- `GET /api/customers/{id}/billing` (wallet, open invoices, periods, states)
- `GET /api/invoices?status=&customer=&after=`, `GET /api/invoices/{id}`, `POST /api/invoices/{id}/void`
- `POST /api/customers/{id}/payments` (needs `Idempotency-Key`), `GET /api/payments`, `POST /api/payments/{id}/reverse`
- `POST /api/customers/{id}/wallet/adjust`
- `POST /api/customers/{id}/suspend` gains `kind` and `reason`; `/reactivate` is refused with 403 when the kind needs a higher role

Every write has optimistic `revision`, keyset pagination, audit rows with ids
and amounts but no names or phone numbers.

## Frontend

On the customer page: a billing card with the three states side by side
(money, subscription, network) plus the customer status, wallet balance,
open invoice, "record payment" and the period history. An Invoices screen
and a Payments screen with filters. Overdue lists (due in 2 days, in 5 days,
overdue, part-paid) come from the same queries. KES entered as text and
converted on the server.

## Tests

- Migration: wallet cannot go negative; `wallet_movements`, periods and journal immutable; one invoice per period; payment keys unique; RLS between two ISPs.
- Rules: price change mid-period keeps the old price and applies at renewal; early renewal extends from the expiry; renewal after expiry starts at payment; anchor day 31 in short months; several months at once.
- Payments: exact, partial then top-up, overpay, repeated key (no second journal entry), same key with a different amount (409), concurrent identical payments (one wins), concurrent different payments on one wallet.
- Atomicity: failure after the journal post rolls back payment, movement and period together.
- Reconciliation test: sum of all wallets equals the `Customer wallets` journal balance after a random sequence of payments, settlements, adjustments and reversals.
- Suspension: payment lifts a payment suspension, not administrative or security; non-owner cannot lift security; suspended customer can pay.
- Reversal: once only; undoes the settlement and ends the period; journal stays balanced.
- Clock: running twice issues one invoice and one event per transition.
- Roles table and MFA gating; audit rows carry no personal data.

## Delivery plan and coordination

1. This design (docs only, no migration number consumed).
2. After approval: **0017 on top of 0016.** Network infrastructure (ChatGPT) takes 0016; 6B must be built on a main that already contains it, because the schema version check requires every earlier number. Whichever PR merges second rebases `EXPECTED_SCHEMA_VERSION` and the CI "applies 3-N" lines.
3. 6B-1 schema, journal accounts, payments and wallet with tests; 6B-2 subscriptions, invoices and clock; 6B-3 screens.

## Questions for the owner (defaults used if not answered)

1. **Revenue timing:** recognised when an invoice is paid (cash basis, no receivables account). Default. The alternative (book revenue when the invoice is issued, with a receivables account) is more accounting, and the ISP's accountant may prefer it.
2. **VAT:** prices are treated as final amounts with no tax line, like excise (off). Say if OxyWiFi must show VAT on invoices.
3. **Invoice lead time:** 5 days before the period ends. Per ISP setting.
4. **Finance role** may record and reverse payments but not edit customers or plans. OK?
5. **Security suspensions** lifted by the owner only. OK?
6. **Hotspot** purchases while time remains (6D): extend the end time, the same idea as early PPPoE renewal. Default.
