# Phase 6C slice 2: M-Pesa receipts and C2B matching (design for approval)

Status: **design only, awaiting owner approval.** No migration file, route or
code is written by this document. The SQL below is the exact proposed
`0037_mpesa_receipts.sql`. Sandbox only until the owner approves go-live.
Builds on `docs/phase-6c-mpesa-design.md` and the merged settings slice.

## Two rules everything below serves

1. **A confirmed receipt is never lost.** Once a callback passes authentication
   it is written to `isp.mpesa_receipts` in its own committed transaction,
   before any matching or crediting, whether or not the customer can be found.
2. **An unverified callback never has a financial effect.** No payment row, no
   journal entry, no wallet credit, no subscription change comes from a
   callback alone. Money moves only from a receipt whose verification is
   `verified` (by Safaricom's own transaction status, or by a named staff
   member with a recorded reason).

## What Safaricom sends (to be re-confirmed against the Daraja docs at build)

C2B confirmation body fields: `TransactionType`, `TransID` (the M-Pesa receipt
number), `TransTime` (`yyyyMMddHHmmss`), `TransAmount` (a decimal string such as
`"100.00"`), `BusinessShortCode`, `BillRefNumber` (what the customer typed as
the account; absent for a Till), `InvoiceNumber`, `OrgAccountBalance`,
`ThirdPartyTransID`, `MSISDN` (masked or hashed depending on the API version)
and the payer names. Callbacks are **not signed**, so authenticity is built from
the layers below, never from the payload alone.

## Callback trust model

A callback is accepted for storage only if all of these hold:

1. **Secret path.** `POST /public/mpesa/c2b/{token}/confirmation`. The token is
   256 random bits, shown once to the owner when created or rotated, and stored
   only as a SHA-256 hash. It identifies the ISP and the environment. Unknown
   token: 404, nothing stored, audited with rate limiting.
2. **Source allow-list.** The client address (existing trusted-proxy handling)
   must be in `MPESA_CALLBACK_ALLOWED_IPS`, taken from Safaricom's current
   published list at deployment. Production refuses to start with that list
   empty while any ISP has M-Pesa enabled; the list is configuration, never
   hard-coded.
3. **Strict body.** JSON object, 4 KiB limit, exact field set and types,
   `TransID` 8 to 20 uppercase letters or digits, amount a positive decimal with
   at most two decimals, `TransTime` a real time within the last 24 hours and
   not in the future. Anything else: rejected, audited, nothing stored.
4. **Shortcode binding.** `BusinessShortCode` must equal the Paybill or Till
   configured for that ISP and that environment.
5. **Idempotent storage** (below). Repeats and replays never change a row.

Safaricom is always answered `ResultCode 0` for a body that passed 1 to 4,
including a repeat, so it does not retry forever. Rejections answer a non-zero
code. The validation URL is not used: the ISP registers the confirmation URL
only, with response type `Completed`, so a payment is never refused because our
side was busy. Registering the URLs with Safaricom is a separate, owner-approved
live step and is not part of this slice.

If M-Pesa is switched off for the ISP when a genuine receipt arrives, it is
still stored (rule 1) and marked `held` with reason `integration_disabled`.

## Verification (rule 2)

After storage a worker verifies each receipt independently of the callback:

- **Primary:** Safaricom's Transaction Status API for that `TransID`, using the
  ISP's initiator credentials (added to the existing write-only credentials
  secret; no schema change). The result arrives on a second secret-path
  callback `/public/mpesa/status/{token}`, which is authenticated the same way
  and only ever updates a receipt that is waiting for verification. The
  verified amount, shortcode and receipt number must equal the stored ones;
  any difference marks the receipt `failed` and raises an alert.
- **Fallback:** a staff member verifies a receipt by hand (for example from the
  M-Pesa statement or the SMS), with a mandatory reason and evidence reference.
  This needs its own permission and cannot be the person who last changed the
  M-Pesa credentials for that ISP.
- A receipt that cannot be verified stays `pending` and visible. It is never
  silently credited and never silently dropped.

## Matching and allocation

Only a `verified`, `production`, `unmatched` receipt is considered.

- **Paybill:** `BillRefNumber` is trimmed and its spaces and hyphens removed. It
  must pass the existing account-number check (seven digits with a check digit,
  so a one-digit typo or most transpositions never match a different customer)
  and equal exactly one customer's account number in that ISP. A customer who is
  closed or erased is not matched.
- **Till:** there is no account number. The first version leaves Till receipts
  `unmatched` for staff to assign. Phone matching is possible only if the
  payload carries a usable number; that is decided at build (decision D3).
- **Amounts.** Whatever the amount, a matched receipt becomes a normal payment:
  it credits the customer's wallet, and the existing settlement pays invoices
  from the wallet when it covers them in full. So an **underpayment** simply
  sits in the wallet until topped up, an **overpayment** leaves a wallet credit,
  and a **partial payment** is never applied part-way to an invoice. No amount
  is rejected for being "wrong"; zero or negative is refused at storage.
- **Atomic allocation.** One transaction locks the receipt row, re-checks it is
  still verified and unmatched, creates the payment through the **same code path
  as staff-recorded payments** (method `mpesa`, `external_ref` = `TransID`,
  idempotency key `mpesa:{receipt id}`, no human recorder, inserted by the
  system worker, journal Dr 1020 M-Pesa, Cr 2100 Customer wallets), then marks
  the receipt matched with the payment id. Either all of it commits or none.
  A retry after a crash finds the existing payment by its idempotency key and
  completes the link instead of paying twice.
- **Sandbox never allocates.** A database check forbids a payment link on a
  non-production receipt. Sandbox receipts are stored, verified and matched in
  dry-run (`simulated_customer_id`) so the whole flow can be tested without a
  shilling touching the books. Allocation itself is covered by automated tests
  using the production code path against a test database.

## Recovery

Storage commits first. A background worker (same pattern as the SMS and voucher
workers) then moves each receipt forward with bounded retries (`attempts`,
`next_attempt_at`, a short `last_error` code, never payload text). A crash or
restart at any point resumes from the stored state. A receipt stuck past a set
age raises an alert. Nothing depends on Safaricom calling again.

## Staff queue and manual reconciliation

Permissions reuse the existing set: viewing needs `billing.read`; assigning,
holding and dismissing need `payments.record`; staff verification needs
`payments.record` plus the separation rule above. Every action needs a
verified second step and a written reason (3 to 500 characters), is audited, and
never edits a receipt's identity fields.

| Method | Path | Purpose |
|---|---|---|
| GET | `/mpesa/receipts?state=&after=&limit=` | Queue and history, newest first, cursor paging |
| GET | `/mpesa/receipts/{id}` | One receipt with its audit trail |
| POST | `/mpesa/receipts/{id}/assign` | Staff assigns a verified unmatched receipt to a customer |
| POST | `/mpesa/receipts/{id}/verify` | Staff verification with reason and evidence |
| POST | `/mpesa/receipts/{id}/hold` | Park a receipt with a reason |
| POST | `/mpesa/receipts/{id}/release` | Return a held receipt to matching |
| POST | `/mpesa/receipts/{id}/dismiss` | Mark "not ours"; no financial effect, row kept |
| GET | `/mpesa/reconciliation?from=&to=` | Totals by state, and receipts against journal account 1020 |
| POST | `/mpesa/callback-token/{environment}/rotate` | Owner only; returns the new URL once |
| POST | `/public/mpesa/c2b/{token}/confirmation` | Safaricom confirmation (public, token-authenticated) |
| POST | `/public/mpesa/status/{token}` | Safaricom status result (public, token-authenticated) |

`assign` on a Till or mistyped-reference receipt reuses the allocation
transaction above. `dismiss` and `hold` never create a payment. Reversal of an
allocated payment stays the existing owner-controlled reversal flow.

## Reconciliation view

The daily summary compares, per ISP and day: receipts by state, the sum of
verified production receipts, the sum of payments created from them, and the net
movement of journal account 1020 for those payments. Any difference, a verified
receipt with no payment, or a payment with no receipt is listed as an exception.
Statement upload (and an API fetch where Safaricom offers one) is the next
slice; it feeds the same comparison.

## Proposed schema: `0037_mpesa_receipts.sql` (exact, not yet written to the repo)

```sql
-- Hashed callback tokens. The token is shown once and never stored in clear.
CREATE TABLE isp.mpesa_callback_tokens (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    environment text NOT NULL CHECK (environment IN ('sandbox', 'production')),
    token_hash bytea NOT NULL CHECK (octet_length(token_hash) = 32),
    created_by uuid NOT NULL REFERENCES isp.users (id),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, environment),
    UNIQUE (token_hash)
);
-- RLS: owner-scoped select/insert/update for isp_app; a narrow SECURITY DEFINER
-- function isp.mpesa_resolve_token(bytea) is the only way the public callback
-- route can find a tenant from a token, and returns tenant and environment only.

CREATE TABLE isp.mpesa_receipts (
    tenant_id uuid NOT NULL REFERENCES isp.tenants (id),
    id uuid NOT NULL DEFAULT gen_random_uuid(),
    environment text NOT NULL CHECK (environment IN ('sandbox', 'production')),
    source text NOT NULL CHECK (source = 'c2b'),
    shortcode text NOT NULL CHECK (shortcode ~ '^[0-9]{5,7}$'),
    trans_id text NOT NULL CHECK (trans_id ~ '^[A-Z0-9]{8,20}$'),
    trans_time timestamptz NOT NULL,
    amount_minor bigint NOT NULL CHECK (amount_minor BETWEEN 1 AND 1000000000000),
    bill_ref text CHECK (bill_ref IS NULL OR length(bill_ref) <= 100),
    msisdn_hint text CHECK (msisdn_hint IS NULL OR length(msisdn_hint) <= 20),
    payload_sha256 bytea NOT NULL CHECK (octet_length(payload_sha256) = 32),
    verification text NOT NULL DEFAULT 'pending'
        CHECK (verification IN ('pending', 'verified', 'failed')),
    verified_by uuid REFERENCES isp.users (id),
    verification_reason text CHECK (verification_reason IS NULL
        OR length(btrim(verification_reason)) BETWEEN 3 AND 500),
    verified_at timestamptz,
    allocation text NOT NULL DEFAULT 'unmatched'
        CHECK (allocation IN ('unmatched', 'matched', 'held', 'dismissed')),
    hold_reason text CHECK (hold_reason IS NULL OR length(hold_reason) <= 60),
    customer_id uuid,
    payment_id uuid,
    simulated_customer_id uuid,
    assigned_by uuid REFERENCES isp.users (id),
    allocation_reason text CHECK (allocation_reason IS NULL
        OR length(btrim(allocation_reason)) BETWEEN 3 AND 500),
    attempts integer NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 20),
    next_attempt_at timestamptz NOT NULL DEFAULT now(),
    last_error text CHECK (last_error IS NULL OR length(last_error) <= 40),
    created_at timestamptz NOT NULL DEFAULT now(),
    matched_at timestamptz,
    PRIMARY KEY (tenant_id, id),
    UNIQUE (tenant_id, environment, trans_id),            -- one row per receipt
    FOREIGN KEY (tenant_id, customer_id) REFERENCES isp.customers (tenant_id, id),
    FOREIGN KEY (tenant_id, payment_id, customer_id)
        REFERENCES isp.payments (tenant_id, id, customer_id),
    -- Money moves only for a verified production receipt, once, with a payment.
    CONSTRAINT mpesa_receipts_matched CHECK (
        (allocation = 'matched') = (payment_id IS NOT NULL AND customer_id IS NOT NULL
                                    AND matched_at IS NOT NULL)),
    CONSTRAINT mpesa_receipts_matched_verified CHECK (
        allocation <> 'matched' OR (verification = 'verified' AND environment = 'production')),
    CONSTRAINT mpesa_receipts_sandbox_no_money CHECK (
        environment = 'production' OR (payment_id IS NULL AND customer_id IS NULL)),
    CONSTRAINT mpesa_receipts_verified_fields CHECK (
        (verification = 'verified') = (verified_at IS NOT NULL))
);
CREATE INDEX mpesa_receipts_queue_idx ON isp.mpesa_receipts
    (tenant_id, allocation, verification, created_at DESC, id DESC);
CREATE INDEX mpesa_receipts_work_idx ON isp.mpesa_receipts (next_attempt_at)
    WHERE allocation = 'unmatched' AND verification IN ('pending', 'verified');
CREATE UNIQUE INDEX mpesa_receipts_one_payment ON isp.mpesa_receipts (tenant_id, payment_id)
    WHERE payment_id IS NOT NULL;
-- RLS forced, tenant-scoped select; insert by the system worker only (the public
-- callback); update limited to the verification/allocation/attempt columns;
-- identity columns (environment, shortcode, trans_id, trans_time, amount_minor,
-- bill_ref, msisdn_hint, payload_sha256) are immutable by trigger.
-- No DELETE grant. Only the allocation function may set payment_id.
INSERT INTO isp.schema_version (version) VALUES (37);
```

Callback conflicts: a second callback for the same `TransID` with a different
amount, shortcode or reference changes nothing, writes an audit event
`mpesa.receipt_conflict` (ids and hashes only) and raises an alert; the first
stored row stands and staff investigate.

## What this slice does not do

No STK Push (next slice, simpler because Safaricom has a query API for it), no
hotspot receipts, no statement upload, no registering URLs with Safaricom, no
router change, no subscription activation. Access intents still follow the
existing subscription and settlement flow after a payment exists.

## Decisions for the owner

- **D1 Verification.** Recommended: every receipt is verified by Safaricom's
  Transaction Status API (needs initiator credentials per ISP and one more
  callback), with staff verification as the fallback. Alternative: trust an
  authenticated callback, credit at once and reconcile against the statement
  afterwards. That is faster to build but credits money before it is verified,
  which breaks the rule you set, so I do not recommend it.
- **D2 Sandbox allocation.** Recommended: dry-run only, enforced by a database
  check, so test money can never enter the books.
- **D3 Till matching.** Recommended for the first version: Till receipts go to
  staff. Phone matching is added later only if Safaricom's payload carries a
  usable number.
- **D4 Staff verification rights.** Proposed: `payments.record` plus "not the
  person who last changed that ISP's M-Pesa credentials". Confirm or name a
  stricter rule.
- **D5 Alert channel** for stuck, failed or conflicting receipts: audit plus the
  existing SMS notice to the owner, or audit only.
- **D6 Safaricom address list.** Who supplies the current list for production
  (it must come from Safaricom's own published source at deployment time).
