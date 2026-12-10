# Phase 6C: real M-Pesa payments (design)

Status: **design only, for owner review.** No code, migration, route,
credential, callback registration or router change. Nothing here is approved
for build. Findings it answers: `docs/mpesa-readiness-audit.md` (PR #125).

## Goal

Let a customer pay an ISP by M-Pesa and have Stemic record the money, credit
the right customer or sell the right hotspot pass, and show the ISP exactly
what was received and what is unexplained. Money must never be lost, never be
counted twice, and never open access without a confirmed payment.

## Non-goals

- No payouts, refunds to M-Pesa, reversals through Safaricom or any money out.
  Refunds stay wallet credits (6B decision).
- No router change. A paid pass remains an intent that the network side acts
  on later, as today.
- No eTIMS or tax-authority integration (decisions.md).
- No real payments until sandbox tests pass and the owner approves go-live.

## Decisions already on record

- Each ISP owns its Paybill or Till; Stemic never holds the money.
- Paid, provisioned and connected are separate states.
- Credentials are per ISP, stored with the existing envelope encryption.

## Two payment routes

1. **STK Push** for the hotspot portal and for "pay now" prompts: the system
   starts the payment, so it knows which order or invoice it is for.
2. **C2B Paybill** for customers who pay the ISP's Paybill directly with their
   account number: the customer starts it, so Stemic must match it.

Both end in the same place: one confirmed receipt, one journal entry.

## Data model (new migration, not 0035 until approved)

- `isp.mpesa_settings` per tenant: environment (`sandbox` or `production`),
  shortcode, shortcode type (paybill or till), enabled flag, callback secret id,
  status, who changed it and when. Secrets (consumer key and secret, passkey)
  go in the existing encrypted secret store under reserved names, write and
  list only, never returned to the browser.
- `isp.mpesa_attempts` (STK): one row per prompt. Tenant, target (hotspot order
  or invoice or wallet top-up), phone, amount, `merchant_request_id`,
  `checkout_request_id` (unique per tenant), state, result code, timestamps.
  States: `created`, `sent`, `succeeded`, `failed`, `cancelled`, `timed_out`,
  `unknown`. Only forward transitions; `succeeded` and `failed` are final.
- `isp.mpesa_receipts`: **every** confirmed M-Pesa transaction, from either
  route, whether or not it matched anything. Tenant, receipt number (unique per
  tenant), amount, phone as received, bill reference, source (`stk` or `c2b`),
  raw payload hash, `received_at`, `matched_to` (null until matched), match
  state (`matched`, `unmatched`, `held`). Immutable except the match fields.
  This is the single source that reconciliation compares against.
- `isp.hotspot_orders`: add a unique `(tenant_id, payment_ref)` where not null,
  so one receipt can never pay two orders (audit finding 7).
- Matching creates the existing records: a staff-style `payments` row and wallet
  credit for subscriptions and top-ups, and the existing hotspot journal and
  pass for orders. The receipt number is the existing `external_ref`, so the
  current uniqueness and fingerprint rules apply unchanged.

## Callback trust model

Safaricom callbacks are not signed, so a callback is never believed on its own.

1. Per-tenant, unguessable callback path (random token, rotatable). A wrong
   token is a 404 and is audited and rate limited.
2. Allow-list of Safaricom source addresses at the proxy, from Safaricom's
   current published list (kept in config, not hard coded; the list must be
   checked at build time).
3. Strict body validation: exact schema, size limit, `CheckoutRequestID` must
   exist and be in `sent`, amount and phone must equal the attempt, shortcode
   must equal the tenant's.
4. **Confirm by query:** before money is recorded, Stemic calls the STK status
   query (or, for C2B, relies on the confirmation plus the end-of-day statement
   check) and records the result. A callback alone can mark an attempt
   `callback_seen`, never `succeeded`.
5. Replays and duplicates are normal: handling is idempotent on receipt number.
6. Every callback, query and rejection writes an audit event (ids and hashes,
   no secrets, no full phone numbers).

## STK flow

1. Customer chooses a pass on the portal. Order is created as today (pending,
   15-minute expiry, five per phone per ten minutes).
2. Stemic creates an attempt in `created`, sends the push, stores the request
   ids, moves to `sent`. A failed send is `failed` with the reason.
3. Callback arrives. After validation and status query: success records the
   receipt, marks the attempt `succeeded`, and in one transaction pays the
   order (journal, pass) exactly like the mock does today. Failure or
   cancellation marks the attempt final and leaves the order pending.
4. No callback within a bounded time: poll the status query a few times, then
   `timed_out`. A timed-out attempt is **not** treated as failed: a late
   success is still possible (see below).
5. The pass and any router intent appear only after step 3.

## C2B flow

1. Customer pays the ISP's Paybill with their account number as the reference.
2. Validation (if enabled for that ISP): accept only when the reference
   matches a known customer account number and the amount is positive. Default
   is to accept all and sort afterwards, because refusing a real payment is
   worse than holding it.
3. Confirmation: record the receipt. Match by account number to a customer; if
   exactly one customer matches, create the payment and wallet credit through
   the existing payment path. Settlement then runs as today.
4. No match, several matches, wrong format, closed customer: state `unmatched`.
   Nothing is credited; the money is visible to staff.

## Late and unknown outcomes

- **Late success** (callback or statement shows paid after an order expired or
  an attempt timed out): the receipt is recorded; the order is not reopened.
  The amount is credited to the customer's wallet if the phone matches a
  customer, otherwise held as unmatched for staff. The customer is told by SMS.
  Money is never dropped and access is never granted without a pass.
- **Unknown** outcome stays `unknown` until the status query or the statement
  resolves it. It is shown to staff, never silently retried as a new charge.
- Never send a second prompt for an order while an attempt is `sent`.

## Reconciliation

- Daily job per ISP compares `mpesa_receipts` with the journal account
  1020 and with the ISP's M-Pesa statement. Statement source: start with a
  staff upload of the statement CSV; automate only if Safaricom offers a
  suitable API for that ISP. Open question below.
- A report shows: matched, unmatched, held, receipts with no journal entry,
  journal entries with no receipt, amount differences. Each exception has an
  owner action (assign to customer, hold, mark as not ours) with a mandatory
  reason, recorded in the audit log and the journal where money moves.
- Assigning an unmatched receipt to a customer reuses the staff payment path
  (idempotent on the receipt number) and needs the payments permission.
- Unmatched older than a set number of days raises an alert.

## Permissions and audit

- Settings and credentials: owner only, MFA session, every change audited.
- Viewing receipts and unmatched queue: new permissions, read-only for support.
- Assigning or releasing held money: separation of duties like reversals (not
  the person who configured the matching rule).
- Audit events: attempt created, sent, callback received (accepted or
  rejected), status query, receipt recorded, matched, assigned, held.

## Safety switches

- Per-ISP `enabled` flag, off by default; sandbox and production are separate
  credentials and a tenant cannot be both.
- Global kill switch that stops new prompts and pauses matching but still
  records receipts.
- **Production guard:** the mock payment route refuses to start with the
  production cookie setting (finding 17). This lands first, as its own small PR.
- Rate limits on prompts per phone and per tenant; amount bounds per ISP.

## Rollout

1. Production guard for the mock flag.
2. Settings and secrets, no payments.
3. Receipts table and C2B in **sandbox**, matching and unmatched queue.
4. STK attempts and callbacks in **sandbox** with the replay and failure tests.
5. Reconciliation report and statement upload.
6. Owner review, then one pilot ISP in production with a low amount cap and
   daily manual reconciliation for the first weeks.

## Test plan (offline, no live calls)

Fake Safaricom server in tests. Cases: success; user cancels; wrong PIN
(failure); timeout then late success; duplicate callback; callback replayed
after final; wrong amount; wrong phone; wrong shortcode; unknown checkout id;
wrong callback token; oversize or malformed body; C2B exact match, no match,
two matches, closed customer; same receipt to two orders (must fail); two
simultaneous callbacks for one receipt (one credit); kill switch on;
tenant isolation; secrets never in responses or logs.

## Owner decisions (recorded 2026-12-10)

1. **Accounts:** OxyWiFi already has a Paybill or Till and a Daraja app.
   Whether the Daraja app is approved for production use is still to be
   confirmed with its go-live evidence before any production step.
2. **Both Paybill and Till.** The settings hold a shortcode type per
   shortcode, and an ISP may have more than one. Matching differs by type:
   - Paybill: match by account number (bill reference) to a customer.
   - Till (buy goods): there is no account number, so match by the payer's
     phone number to exactly one open customer; otherwise `unmatched`. STK Push
     for a Till uses the buy-goods transaction type, not the paybill one.
   The phone as received is a masked identifier in the payload, so a phone match
   is only used when the payload carries a usable number; if not, the receipt is
   `unmatched` and staff assign it. Confirm against Safaricom's docs at build.
3. **Reconciliation: both.** Staff statement upload ships first (rollout step
   5); an API-based statement fetch follows as a later slice where Safaricom
   offers it for that ISP. Both feed the same comparison.
4. **Late payments: wallet credit by default** when the phone matches exactly
   one customer, otherwise held for staff, as proposed.
5. **Amount cap: no Stemic-imposed cap.** Safaricom's own per-transaction and
   daily limits still apply. Each ISP keeps an optional owner-set cap and a
   global kill switch, left empty by default; the owner may set one for the
   first live weeks.
6. **Hotspot receipts in the payments list: yes, as one unified view.**
   `mpesa_receipts` is the single list of money received. The payments page
   gains a source filter (subscription payment, top-up, hotspot sale, unmatched)
   reading that table. A hotspot sale does **not** get a wallet payment row,
   because it has no customer wallet and would otherwise be credited twice. Its
   receipt links to the order and the existing journal entry.

## Still open

1. Production approval of the Daraja app (evidence of go-live status).
2. Confirm `PORTAL_MOCK_PAYMENTS` is off on `stemic-prod` (audit finding 17).
3. The owner's first-weeks cap, if any, once the pilot is scheduled.

## Not decided here

Exact Daraja endpoints, field names and Safaricom's current source address list
must be confirmed against Safaricom's documentation at build time; this design
fixes behaviour, not the wire format.
