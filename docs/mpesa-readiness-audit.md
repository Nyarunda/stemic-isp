# M-Pesa payments and reconciliation: readiness audit

Status: **audit only.** No code, migration, route, credential or router change.
Nothing live was run: no payment, no credential read, no callback registration.
Source: this repository at main `9de0716` (schema 34).

## Verdict

**Real M-Pesa is not built.** There is no STK Push client, no C2B Paybill
integration, no callback or confirmation route, and no per-ISP Daraja
credential handling. The designs say so explicitly (6C "mock only until you
approve real payments"). Today money enters Stemic in only two ways:

1. **Staff record a payment already received** (cash, M-Pesa, bank, other),
   with the M-Pesa receipt typed in by hand (`routes/billing.rs`).
2. **Hotspot portal mock payment** (`routes/portal.rs::mock_pay`), which marks
   an order paid with no money moving. It exists only when
   `PORTAL_MOCK_PAYMENTS=true`.

So the pilot cannot collect hotspot or subscription money automatically. A
customer's M-Pesa payment must be noticed by a person and recorded by hand.

## Findings

Legend: **Implemented**, **Partial** (partially implemented), **Missing**,
**Unverified** (cannot be shown from the repository).

| # | Area | Class | Evidence | Gap / action |
|---|---|---|---|---|
| 1 | Production vs sandbox configuration | Missing | No M-Pesa settings in `config.rs`; only `portal_mock_payments` (line 35, parsed at 128). | Add explicit environment config (sandbox/production) with startup validation. |
| 2 | STK Push | Missing | No Daraja client anywhere in `backend/`. | Build, behind a tenant-level switch. |
| 3 | C2B Paybill (validation/confirmation) | Missing | No route in `lib.rs`; no C2B code. | Build; needed for customers who pay the Paybill directly. |
| 4 | Callback authentication and validation | Missing | No callback route. Safaricom does not sign callbacks, so design needs network allow-listing, an unguessable per-tenant path, request-body checks and a status query to confirm. | Design before building. |
| 5 | Payment to customer and subscription mapping | Partial | Staff path maps a payment to a chosen customer and credits the wallet; settlement pays invoices from the wallet (`settlement.rs`). Paybill account reference = customer account number is only a design note (`phase-6-customers-plans-design.md`). No automatic matching. | Implement account-number matching for C2B; order id for STK. |
| 6 | Duplicate prevention and idempotency (staff path) | Implemented | Unique `(tenant, idempotency_key)` and `(tenant, method, external_ref)`; request fingerprint; a different body with a reused key or receipt is 409 with an audit event (`billing.rs` lines 143-200; `0017_billing.sql`; `tests/billing_schema.sql`). Racing duplicates credit once (`billing_payments.rs`). | None for the staff path. |
| 7 | Duplicate prevention (hotspot orders) | Partial | Order payment is locked and idempotent (`mock_pay` locks the pending row; journal key `hotspot:{order_id}`). But `hotspot_orders.payment_ref` has **no uniqueness constraint** (`0020_hotspot_portal.sql` line 64), so one M-Pesa receipt could be attached to two orders once real payments exist. | Add a unique `(tenant_id, payment_ref)` in the real-payment migration. |
| 8 | Pending, failed, cancelled, successful states | Missing | `hotspot_orders.status` allows only `pending` and `paid` (line 63). No failed, cancelled, timed-out or unknown states and no transaction table. | Add a payment-attempt table with full lifecycle, separate from the order. |
| 9 | Reconciliation and unmatched payments | Missing | No unmatched or suspense account, no import of Safaricom statements, no matching job. Existing "reconciled" checks compare wallets to the journal and voucher sales to the journal (`reports.rs`), not the bank/M-Pesa side. | Add an unmatched-payments queue and a daily statement comparison. |
| 10 | Tenant credentials and Paybill configuration | Missing | Encrypted per-ISP secret storage exists and fits (`secrets_store.rs`, envelope encryption, write-and-list only), but nothing stores a Paybill/Till, consumer key/secret or passkey, and the decision "each ISP owns its Paybill/Till" (`decisions.md`) has no schema. | Add tenant settings plus secrets entries; never return secrets to the browser. |
| 11 | Financial journal integration | Partial | Journal posting, account `1020 M-Pesa`, wallet and tax split all exist and are DB-checked; the hotspot mock posts Dr 1020 / Cr 4100 / Cr 2200 with a stable key. Hotspot sales bypass the `payments` table and wallet, so they do not appear in payment lists. | Decide whether hotspot receipts should also create a payment record for one reconciliation view. |
| 12 | Audit trail | Implemented (staff path); Partial (hotspot) | Audit events on payment, conflict, reversal, order paid (with a `mock: true` flag). No audit for any gateway event because none exists. | Audit every callback, status query and mismatch. |
| 13 | Retry and recovery from interrupted payments | Missing | An order simply expires after 15 minutes (`expires_at`). There is no status query, no late-callback handling, no refund-on-late-payment rule. | Define: late success after expiry creates the pass or a wallet credit, never lost money. |
| 14 | Reversal and refund | Implemented (internal) | Reversal with separation of duties and MFA; refunds are wallet credits only; no payout path by design. | A gateway reversal (Safaricom) is out of scope and unbuilt. |
| 15 | Abuse limits | Implemented | At most 5 orders per phone in 10 minutes (`ORDERS_PER_PHONE`). | Needed again for STK prompts; keep. |
| 16 | Automated tests | Partial | Staff-payment tests (idempotency, validation, races, wallet/journal reconciliation, tenant isolation), portal order tests using the mock, and DB-level `billing_schema.sql`. No tests for a gateway, callbacks or unmatched money because none exist. | Tests come with the build. |
| 17 | Mock exposure in production | Unverified (**risk**) | `mock-pay` is a **public, unauthenticated** route (`lib.rs` 195-196). When the flag is true anyone with an order id can mark it paid for free and receive a pass. The only guard is the env flag; there is no check that production refuses it, and the production environment file is not in this repository (CI sets it for e2e only, `.github/workflows/e2e.yml` line 48). | **Confirm `PORTAL_MOCK_PAYMENTS` is not true on `stemic-prod`.** Recommend a startup refusal when the flag is on together with `cookie_secure=true` (the production setting). |
| 18 | Live M-Pesa status | Unverified | Nothing in the repository shows an approved Daraja app, Paybill or Till, or go-live. | Owner to confirm: does OxyWiFi have a Paybill/Till and a Daraja app, and is it production-approved? |

## Missing for commercial deployment

1. Per-ISP Daraja settings and secrets, with sandbox/production separation.
2. STK Push client and C2B confirmation endpoint with authentication design.
3. Payment-attempt table with full lifecycle, timeouts, status query, late-payment rule.
4. Receipt uniqueness on hotspot orders; one receipt, one sale.
5. Unmatched-payments queue and a daily Safaricom statement comparison.
6. Audit for every gateway event; alerting on callback failures.
7. Kill-switch and a production guard so the mock can never run live.
8. Tests: replayed callbacks, amount mismatch, wrong shortcode, late success, partial/duplicate delivery.

## Recommended order

1. **Now, no code:** owner confirms finding 17 (mock off in production) and finding 18 (Paybill/Till and Daraja status).
2. **Small PR:** production guard for the mock flag (startup refusal), with a test.
3. **Design PR (docs only):** real M-Pesa design covering findings 1-5, 7-10, 13: data model, callback trust model, late-payment and unmatched handling, rollout in sandbox first.
4. **Build in slices:** settings and secrets; payment attempts and STK; C2B; reconciliation.
5. Real payments stay off until sandbox tests pass and the owner approves go-live.

## Boundaries of this audit

Source and tests were read only. No production system, credential, Safaricom
portal or router was accessed, and no payment or callback was made. Whether a
Paybill or Daraja account exists, and what `stemic-prod` actually runs with,
cannot be established from the repository.
