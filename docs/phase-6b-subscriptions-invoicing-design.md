# Phase 6B: subscriptions, invoices, wallet (design for approval)

Status: design only (revised 7 December 2026 after owner review). No code, no migration, no money, no router contact.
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
grants and no DELETE, as in 6A. Amounts are integer minor units, KES. Facts are
never edited: a correction is a new compensating row that points at what it
corrects. A few rows carry a one-way "reversed" marker set once by a
function; that is the only mutation allowed and it is listed per table.

- `isp.subscriptions`: one live PPPoE subscription per customer. `plan_id`, `status` (`active`, `cancelled`), `anchor_day`, `next_plan_id` (a plan change waiting for renewal), `revision`.
- `isp.invoices`: `invoice_number` (per-ISP counter, `INV-000123`, never reused, kept when voided), `customer_id`, `subscription_id`, `sequence_no` (1, 2, 3 per subscription; unique with the subscription), `period_months`, snapshot of terms (`plan_id`, `plan_revision`, price, speeds, FUP, grace), `net_minor`, `tax_minor`, `gross_minor` (what the wallet pays), `tax_rate_bp` and `tax_mode` as applied, `due_at`, `kind` (`regular`, `prepaid`), `voided_at/by/reason`. **No paid flag and no period dates**: an invoice is paid exactly when it has a live settlement, and dates are fixed when it is settled (below).
- `isp.invoice_settlements`: each time an invoice is paid from the wallet. `id` (new uuid every time), `invoice_id`, `period_id`, `wallet_movement_id`, `journal_entry_id`, `settled_at`. Unique live settlement per invoice (partial unique index on rows with no reversal). Reversal is recorded in `isp.settlement_reversals` (below), not by editing this row.
- `isp.subscription_periods`: append-only, never updated. `subscription_id`, `invoice_id`, `settlement_id` (unique), `starts_at`, `ends_at`, plus the snapshot copied from the invoice.
- `isp.period_adjustments`: append-only compensating records for periods: `kind` (`truncated`, `voided`), `effective_at`, `reversal_id`. A period's **effective** range is its own range cut by its adjustment, if any. A deferred constraint trigger rejects any insert that would make two effective periods of one subscription overlap, so the rule holds even if application code is wrong.
- `isp.payments`: one row per money received. `customer_id`, `amount_minor` (> 0), `currency`, `method` (`cash`, `mpesa`, `bank`, `other`), `external_ref`, `idempotency_key`, `request_fingerprint` (SHA-256 of the canonical identity below), `received_at`, `recorded_by`, `journal_entry_id`. Unique `(tenant_id, idempotency_key)` and unique `(tenant_id, method, external_ref)` where `external_ref` is not null. Immutable.
- `isp.wallets`: one row per customer, `balance_minor` with `CHECK (balance_minor >= 0)`, `revision`. Changed only by the billing functions, only under the customer's wallet lock.
- `isp.wallet_movements`: append-only, immutable. `kind` (`payment`, `invoice_settlement`, `adjustment`, `reversal`), signed `amount_minor`, `balance_after_minor`, links to the payment, settlement, adjustment or reversal, and `compensates_movement_id` (unique, set on a reversal movement).
- `isp.payment_reversals` and `isp.settlement_reversals`: the compensating records (see Reversal). `payment_reversals` has its own `idempotency_key` and fingerprint and a unique `payment_id`.
- `isp.wallet_adjustments`: staff credits and debits with mandatory reason, amount, approver.
- `isp.service_settings` gains: `invoice_lead_days` (default 5, 0 to 30), `max_prepaid_periods` (default 12, 1 to 24), `finance_adjust_limit_minor` (default 0, so finance cannot adjust until the ISP raises it), `auto_suspend_days` (default null, off), `time_zone` (default Africa/Nairobi), and the tax settings below.
- Seeded accounts per ISP via `isp.ensure_billing_accounts(tenant)`, idempotent: `1010 Cash`, `1020 M-Pesa`, `1030 Bank`, `2100 Customer wallets`, `2200 Tax payable` (liability), `4100 Subscription revenue` (income), `4900 Adjustments` (expense). A migration backfills existing ISPs; tenant creation calls it.

### Tax is configurable per ISP

`service_settings` holds `tax_mode` (`none`, `inclusive`, `exclusive`), `tax_rate_bp` (basis points, 0 to 5000, e.g. 1600 = 16.00 %), `tax_name` (for the invoice label, e.g. VAT) and `tax_registration` (the ISP's tax number, shown on invoices). Only owner and admin change them (`tenant.manage`, audited, with revalidation). The design makes **no assumption that an ISP owes no tax**:

- New ISPs, the mock environment and all test fixtures default to `none`. That is a default for development, not a statement about production. Before real money, onboarding asks each ISP to choose, and the 6C go-live checklist includes "tax mode confirmed by the ISP". Whether tax applies and at what rate is for the ISP and its advisor to decide; the platform records and computes as configured.
- `inclusive`: the plan price is the gross; `tax = round_half_up(gross * rate / (10000 + rate))`. `exclusive`: the plan price is net and tax is added: `tax = round_half_up(net * rate / 10000)`. Integer arithmetic only, rounded once per invoice, never per line.
- Rate, mode and amounts are **copied onto each invoice when issued**. A later settings change affects only invoices issued afterwards, never an open or paid one. Changing the mode while invoices are open does not reprice them.
- Settlement posts `Dr Customer wallets (gross)`, `Cr Subscription revenue (net)`, `Cr Tax payable (tax)`; tax is zero when mode is `none` and then that line is omitted. The ISP files and pays tax outside the platform; the platform only reports the Tax payable balance per period.

## Period rule (rules 1 and 4)

Calendar month with the anchor day kept (6A decision). Dates are decided **at settlement**, from the moment of settlement and the subscription's effective periods, in the ISP's time zone:

- **First period / renewal after expiry** (no running effective period): `starts_at` = settlement time, `anchor_day` = that day (capped to the month's length when it renews), `ends_at` = start plus `period_months` at the anchor.
- **Early renewal** (a running or future paid period exists): `starts_at` = the latest effective `ends_at`. No days are lost.
- **Several periods at once**: invoices settle oldest sequence first, each starting where the previous one ends.
- **Price**: each invoice carries the terms at its issue time; a running period is never repriced.

### Buying more than one future period (explicit design)

Two different things can happen, and the screen names them so nobody confuses them:

1. **Top-up** (just paying more than the invoice): the extra stays in the wallet. Nothing is locked. When the clock issues the next invoice it is settled automatically from the wallet if the balance covers it, at the price in force **then**. Good for "I'll pay when I can".
2. **Buy N periods now** (`POST /api/customers/{id}/subscription/prepay {periods: N}`): the server issues N invoices immediately (kind `prepaid`, sequences following the last one), each at the **current** plan terms, so the price is **locked** for those N periods. The customer or staff then pays; the wallet settles them in order. Limits: N between 1 and `max_prepaid_periods`; refused while a plan change is pending or the plan is retired; refused for a closed customer; repeating the same request while those invoices are open returns the same invoices (the request carries an idempotency key; a different N is a conflict, not a top-up). If the money is short, the first invoices settle and the rest stay open, still locked, until paid or voided. Voiding a prepaid invoice is allowed only while it is unpaid, and releases the price lock.

A plan change takes effect from the first period whose invoice is issued after the change; prepaid invoices already issued keep their terms.

## Invoices

- The first invoice is issued when the subscription is created.
- `invoice_lead_days` (per ISP, default 5) before the end of the last effective period, the clock issues the next regular invoice, if none is open. Unique `(subscription_id, sequence_no)` stops a repeated tick from creating two.
- An invoice is a demand, not income: revenue is recognised when it is settled (cash basis, default).
- An open invoice may be **voided** with a reason. A settled invoice is not voided: reverse the payment (below); the invoice then returns to open on its own and can be settled again.
- Closing a customer or retiring a plan voids open invoices in the same transaction.

## Payment identity and idempotency (rule 7)

A payment's **identity** is the canonical tuple `(customer_id, amount_minor, currency, method, external_ref, received_at truncated to the second)`; who typed it in and the idempotency key are not part of it. `request_fingerprint` is its SHA-256 (same approach as the journal's `request_fingerprint`).

When a payment arrives with an existing idempotency key **or** an existing `(method, external_ref)`:

- Same fingerprint → success with `created = false`, returning the original payment, its journal entry and the settlement results. Nothing is written, no event is sent.
- Different fingerprint → **409** `payment identity mismatch`, nothing written, and an audit event `billing.payment_conflict` (ids and the two fingerprints only, no amounts or names). A repeated M-Pesa receipt with another amount or another customer is therefore never accepted as "already done".
- The two keys disagree (key A matches payment 1, receipt matches payment 2) → 409 as well.

Reversals use the same discipline: `reverse-payment` carries its own idempotency key and fingerprint `(payment_id, reason)`; the same request returns the original reversal, a different reason or a different payment is 409.

## Money flow (rules 5 and 7)

One rule for every payment, partial, exact or over: **money goes into the wallet first, then settles invoices.**

`record_payment` runs in one transaction on one connection:

1. Take the customer's wallet row `FOR UPDATE`; all billing for that customer is serialised here.
2. Identity check above. Insert the `payments` row.
3. Journal entry (via the existing `journal::post`): **Dr** Cash/M-Pesa/Bank, **Cr** Customer wallets, key `payment:{payment_id}`.
4. Wallet movement `payment`.
5. **Settle loop**, oldest open invoice first, while the balance covers its `gross_minor`: create a new `invoice_settlements` row (new uuid), the period, the wallet movement and the journal entry, key `settle:{settlement_id}`. An invoice is never part-paid; a partial payment stays in the wallet and the screen shows "KES 400 in wallet, KES 600 still needed".
6. Lift a `payment` suspension if the current period is now paid.
7. Outbox events in the same transaction (see below).

Commit publishes all of it; any failure rolls back payment, wallet, settlement, period, journal and events together, and the journal's deferred balance trigger is the final backstop. Idempotency keys are unique per ISP and derived from ids the transaction itself created, so a crash and retry cannot post a second entry.

### Outbox

Each journal post already enqueues its own outbox event (`journal::post`). On top of that the transaction enqueues `billing.payment_recorded`, `billing.invoice_settled`, `billing.payment_reversed` and `billing.access_changed`, each with a deterministic event id (for example `settlement:{settlement_id}`), so consumers (Phase 5 access applier, SMS, reports) deduplicate on it. As decisions.md already says: effects inside PostgreSQL are exactly once, external effects use the event id as their idempotency key.

## Reversal (compensating records only)

A reversal never edits or deletes a payment, movement, settlement, period or journal entry. It adds compensating rows, all in one transaction, under the same wallet lock.

Definitions: payment *P* of amount *A* is reversed. Wallet money is fungible, so P's money may still be in the wallet or may have paid for later settlements.

1. **Select what to unwind.** Take the settlements of this customer made **after P** that are still live, newest first, and unwind them one by one until `wallet balance + unwound amounts >= A`. Settlements made before P cannot have used P's money and are never touched. If even after unwinding all later settlements the balance cannot cover A (because staff already debited the wallet by adjustment), the reversal is **refused with 409** and a message naming the shortfall; staff fix it with an adjustment first. Nothing is partially reversed.
2. **For each unwound settlement S** (newest first, so a later period is closed before an earlier one):
   - `settlement_reversals` row (`settlement_id`, `reversal_id`), which makes S no longer live;
   - journal: `journal::reverse(S.journal_entry_id)` (the existing once-only mirror entry, which also undoes the Tax payable line);
   - wallet movement `reversal` (+ gross) with `compensates_movement_id` = S's movement;
   - `period_adjustments` row for S's period: `voided` if it had not started yet; `truncated` at the reversal time if it is running (the customer keeps the time already used; access ends now, subject to grace). Periods that have already ended are not touched and the shortfall is shown to staff as a decision for an adjustment (the customer already had that service).
3. **Reverse P itself:** `journal::reverse(P.journal_entry_id)`, wallet movement `reversal` (- A) compensating P's movement, `payment_reversals` row. The balance never goes negative at any step because settlements are unwound before the payment is debited.
4. The invoices of the unwound settlements have no live settlement, so they are **open again**. They can be settled again from other money, now or later, by the normal settle loop. The reversal transaction runs the settle loop once at its end so leftover wallet money pays them immediately where it can.
5. **Re-settlement uses a new settlement id.** Settlement identity is the settlement row's uuid, so the journal key `settle:{new_settlement_id}` can never collide with the reversed one (`settle:{old_id}` stays reserved forever by its reversed entry). The partial unique index permits a new live settlement only because the old one has a reversal. A period is created again from the settlement rules, so dates follow the period rule from the new settlement time; a voided or truncated period is never "revived".
6. Suspension and access follow: if no effective period remains, access intent becomes grace or blocked and `billing.access_changed` is queued. Reversing a payment never lifts or imposes an administrative or security suspension.
7. **Idempotent and auditable:** a retry returns the first result; the journal's once-only reversal rule and the unique `payment_id` on `payment_reversals` make a double reversal impossible even under concurrency. Audit carries ids, amount, reason and the list of unwound settlements, no personal data.

Preview: before confirming, `GET /api/payments/{id}/reversal-preview` returns exactly what step 1 to 4 would do (settlements to unwind, invoices reopened, periods voided or truncated, wallet before and after). The reverse call takes the preview's hash so staff cannot confirm a different outcome than the one they saw (409 and a fresh preview if anything changed).

## Clock (expiry and invoices)

A background tick (every minute, `system_worker` scope, never request input) (a) issues invoices that are due, (b) settles an issued invoice from the wallet when the balance covers it, (c) emits `billing.access_changed` when a period or its grace ends, (d) applies auto-suspend if on. It is idempotent and safe on two instances: rows are claimed with `FOR UPDATE SKIP LOCKED` and every transition is guarded by a unique key. Loss of the tick delays access changes; it can never charge or credit anyone beyond what the wallet already holds.

## Permissions (three separate powers)

Recording money, reversing money and creating money are different permissions.

| Permission | What it allows |
|---|---|
| `billing.read` | View invoices, payments, wallets, periods, overdue lists |
| `payments.record` | Record a payment, buy periods, void an unpaid invoice, change a subscription |
| `payments.reverse` | Reverse a payment (with preview and a reason) |
| `wallet.adjust` | Credit or debit a wallet by hand, always with a reason |
| (existing `tenant.manage`) | Billing settings: lead days, tax, limits, auto-suspend |

`Permission::ALL` grows from 18 to 23 (the five new rows above and `invoices.read` folded into `billing.read`; the test that compares it with `isp.permissions` is updated).

| Role | read | record | reverse | adjust |
|---|---|---|---|---|
| owner | yes | yes | yes | yes, any amount |
| admin | yes | yes | no | no |
| finance | yes | yes | yes | up to `finance_adjust_limit_minor` (default 0 = none) |
| support | yes (balances, no payment details) | no | no | no |
| technician, viewer | no | no | no | no |

Extra controls: a payment cannot be reversed by the person who recorded it unless that person is the owner; an adjustment above the finance limit needs the owner; every one of these three needs an MFA session (owner and finance already require MFA) and `revalidate_tenant_mutation(... true)`; lifting a **security** suspension needs the owner.

## API

- `POST /api/customers/{id}/subscription`, `PATCH ...` (plan change at renewal, cancel)
- `POST /api/customers/{id}/subscription/prepay` (buy N periods, needs `Idempotency-Key`)
- `GET /api/customers/{id}/billing`
- `GET /api/invoices?status=&customer=&after=`, `GET /api/invoices/{id}`, `POST /api/invoices/{id}/void`
- `POST /api/customers/{id}/payments` (needs `Idempotency-Key`), `GET /api/payments`
- `GET /api/payments/{id}/reversal-preview`, `POST /api/payments/{id}/reverse`
- `POST /api/customers/{id}/wallet/adjust`
- `GET/PUT /api/billing/settings`
- `POST /api/customers/{id}/suspend` gains `kind` and `reason`; `/reactivate` is refused with 403 when the kind needs a higher role

Every write has optimistic `revision` where a row is edited, keyset pagination, and audit rows with ids and amounts but no names or phone numbers.

## Frontend

On the customer page: a billing card with the three states side by side
(money, subscription, network) plus the customer status, wallet balance,
open invoice, "record payment" and the period history. An Invoices screen
and a Payments screen with filters. Overdue lists (due in 2 days, in 5 days,
overdue, part-paid) come from the same queries. KES entered as text and
converted on the server.

## Tests

- Migration: wallet cannot go negative; `wallet_movements`, periods and journal immutable; one invoice per period; payment keys unique; RLS between two ISPs.
- Rules: price change mid-period keeps the old price and applies at renewal; early renewal extends from the expiry; renewal after expiry starts at payment; anchor day 31 in short months; several months at once; prepay locks N prices while a top-up does not; prepay limits and repeat.
- Tax: `none`, `inclusive` and `exclusive` rounding at several amounts; a settings change does not alter open or paid invoices; the Tax payable line balances the entry.
- Payments: exact, partial then top-up, overpay, repeated key and same receipt with the same identity (no second entry, `created = false`), same key or receipt with a different amount, customer, method or time (409 and a `billing.payment_conflict` audit row, nothing written), key and receipt pointing at different payments (409), concurrent identical payments (one wins), concurrent different payments on one wallet.
- Reversal: payment that settled one invoice; payment that settled several invoices and periods (all unwound newest first, periods voided or truncated, wallet never negative at any step); settlements before the payment untouched; refusal when an adjustment already spent the money; retry and concurrent double reversal give one result; different reason on retry is 409; periods, movements, settlements and journal rows are never updated; the preview hash must match.
- Re-settlement: after a reversal the invoice is open and can be settled again with a new settlement id; the old `settle:` key is not reused; no overlap of effective periods (constraint trigger test with a hand-made violation).
- Permissions: record, reverse and adjust are separate; the recorder cannot reverse their own payment unless owner; finance adjustment limit; adjustment above it needs the owner.
- Atomicity: failure after the journal post rolls back payment, movement and period together.
- Reconciliation test: sum of all wallets equals the `Customer wallets` journal balance, and settled revenue plus tax equals the settlements, after a random sequence of payments, settlements, adjustments and reversals.
- Suspension: payment lifts a payment suspension, not administrative or security; non-owner cannot lift security; suspended customer can pay.
- Clock: running twice issues one invoice and one event per transition.
- Roles table and MFA gating; audit rows carry no personal data.

## Delivery plan and coordination

1. This design (docs only, no migration number consumed).
2. **One migration for all of 6B: 0017.** Every table, function, trigger, permission row and seeded account above goes into a single `0017_billing.sql`, so no other number is needed and no gap can appear. It is written only after 0016 (network infrastructure, ChatGPT) is on main, because the schema version check requires every earlier number. If ChatGPT's 0016 PR merges second instead, the order is not changed: 0017 waits. Whichever PR merges later updates `EXPECTED_SCHEMA_VERSION` and the CI "applies 3-N" lines.
3. Code PRs after the schema PR carry no migration: 6B-1 payments, wallet and journal postings; 6B-2 subscriptions, invoices, settlement, reversal and clock; 6B-3 screens. Each is tested against the same schema. If a later PR finds the schema wrong, it uses the next free number (0018 or later), never edits 0017 after it has merged.
4. Nothing in 6B touches a router, an M-Pesa account or an SMS provider.

## Decisions (owner, 7 December 2026)

1. Revenue is recognised when an invoice is settled (cash basis, no receivables account).
2. Tax is configurable per ISP (mode, rate, name, registration number); off in the mock and tests, never assumed off in production. Invoice lead time is configurable per ISP (default 5 days).
3. Finance records and reverses payments; adjustment limits are per ISP; security suspensions are lifted by the owner only; hotspot purchases made while time remains extend the end time (6D).
4. Reversal uses compensating records only; reversed invoices can be settled again under a new settlement id; a repeated payment reference must match the full original identity.
5. All money movement is atomic through the existing journal and outbox.

## Open items for the owner

- **Unused time on a truncated period** is not refunded automatically; the customer keeps the time already used. Say if you want a refund tool (a wallet adjustment with a reason covers it for now).
- **Recorder cannot reverse own payment** (except owner): confirm this separation of duties suits a small ISP, where one person often does everything.
