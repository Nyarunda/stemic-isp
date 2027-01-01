# Phase 6C slice 2: M-Pesa receipts and C2B matching (design for approval)

Status: **owner-approved with amendments (2026-12-10). Part A (0037A) is
implemented and merged (PR #134, schema 37); part B (0037B) is not.**

## Implementation status (read this first)

What was merged as `migrations/0037_mpesa_receipts.sql` differs from the SQL
proposed further down, which is kept as the original proposal only:

- **Built (0037A):** `mpesa_receipts` (with `verified_via`, `evidence_ref`, the
  stored status result, and database constraints for sandbox isolation,
  verified-only matching, status-agrees-on-every-fact and staff separation of
  duties), `mpesa_receipt_conflicts` (quarantine), `mpesa_alerts`
  (deduplicated), permission `payments.verify` (owner only), `alert_phone` on
  `mpesa_settings`, and the `mpesa_alert` SMS kind (one text per kind and
  receipt per hour).
- **Not built:** the credential sealer (so status questions are not sent yet)
  and production activation. There is no
  `mpesa_callback_tokens` table: callback tokens live in the sealed secrets
  store (see below). The status path takes an
  already parsed result, and tests use synthetic fixtures.
- **Rule changes made while building:** a person who has *ever* set the ISP's
  M-Pesa credentials cannot verify by hand (stricter than "last"); a receipt
  that arrives while M-Pesa is off for production is held as
  `integration_disabled`; a Till receipt is never matched automatically;
  matching a receipt also needs M-Pesa on for production, credentials stored
  and the receipt's shortcode to be the ISP's own.
- **Callback intake (0037B part 1, no migration):** a public route
  `POST /api/public/pay-callbacks/{tenant}/{token}/confirmation`, outside the
  same-origin check because Safaricom's servers send no Origin. The token is 32
  random bytes, one per environment, stored sealed as `mpesa.callback.<env>`,
  shown once when the owner creates it (`POST /mpesa/callbacks/{env}/token`),
  and compared in constant time. Production also needs the source address to be
  in the allow-list the owner types in (`PUT /mpesa/callbacks/allowed-ips`,
  stored sealed as `mpesa.callback_ips`; nothing is built in; empty list means
  production is refused; ranges wider than /16 or /48 are refused). Sandbox
  needs only the token and its receipts are practice only. A stored
  confirmation is a `pending` claim: no payment, no journal entry. The payer's
  phone number is not kept. Wrong tokens, unknown ISPs and unset tokens all
  answer 404; failures count against the sender's address; tokens and payloads
  are never logged or audited (only a reason code).
- **What the owner must check against Safaricom's official text** (all in
  `backend/api/src/mpesa_c2b.rs`, module `contract`, marked UNVERIFIED): the
  confirmation field names; the amount format; the `TransTime` format and its
  UTC+3 assumption (informational only, never used for matching); the
  acknowledgement body; and whether Safaricom retries on a non-2xx answer. Fix
  only that module and its unit tests if anything differs.
- **Status verification (0037B part 2, migration 0038, schema 38):** table
  `mpesa_status_requests`, one row per Transaction Status question, with a
  random single-use id (plus a read-only policy letting the system worker see which ISPs have M-Pesa on). The answer comes back on
  `POST /api/public/pay-callbacks/{tenant}/{token}/status/{request_id}`, so the
  receipt an answer belongs to is decided by us, not by anything Safaricom
  echoes. It is gated like the confirmation route (token; production also needs
  an allow-listed address), must match the environment of the question, answers
  once and goes stale after 24 hours, and verifies a receipt only through
  `apply_status_result` (all five facts agree). A refusal, or any disagreement,
  fails the receipt; an unreadable answer changes nothing and the question
  expires after an hour. A receipt is asked about at most 5 times, 5 minutes
  apart, then the owner is alerted and a person can still verify it by hand.
- **No outbound client in this build.** The backend has no HTTP client and
  adding one is a separate dependency decision (new crate, `Cargo.lock`). The
  worker therefore runs against `NotWired`: it asks nothing and nothing is ever
  sent to Safaricom. Receipts stay pending until a person with
  `payments.verify` checks them with evidence. A real transport implements
  `mpesa_status::DarajaTransport` (load the stored credentials, obtain a token,
  send `contract::status_request_body` with the `ResultURL` set to the status
  callback address above), plus Register URL, which is also not built. The
  status result format (`ResultCode`, and `ReceiptNo`, `Amount`, `ShortCode`
  parameters) is a UNVERIFIED guess in `mpesa_status::contract`: if it is wrong,
  receipts fail to verify, they are never verified wrongly.
- **Outbound client (part B3, no migration):** `backend/api/src/daraja.rs`,
  `reqwest` 0.12 with rustls (ring provider, bundled webpki roots, as sqlx
  already uses), no HTTP/2, no environment proxy, no cookies; 22 packages added
  to `Cargo.lock`, none changed; `cargo audit` and `cargo deny` pass. Rules, each
  tested: certificates always verified (plain HTTP exists only in a constructor
  named for tests); 5 s connect and 20 s request timeouts; at most 2 idle
  connections per host; redirects never followed; a response is read only up to
  64 KiB; one attempt per call with no automatic retry (a rejected token is
  forgotten so the next call starts fresh); credentials, tokens and callback
  addresses are never logged, audited or put in errors, only fixed codes such as
  `timeout` or `status_500`. Sandbox and production use separate base
  addresses (`DARAJA_SANDBOX_BASE_URL`, `DARAJA_PRODUCTION_BASE_URL`, with
  `PUBLIC_BASE_URL` for the callback addresses) and separate stored credentials.
  **Production is refused by the constant `daraja::PRODUCTION_CONTRACT_VERIFIED`
  (false)**; flipping it is a reviewed code change after the owner has verified
  the official contracts and Safaricom's callback addresses.
- **Register URL:** `POST /mpesa/callbacks/{environment}/register` (owner only)
  sends the ISP's confirmation address (public address plus the stored token)
  for its saved paybill. Only the confirmation address is registered: there is no
  validation endpoint, because a payment must not be stored before it completes.
  Whether Safaricom insists on a validation address is for the sandbox test to
  show. Audited with the environment and a result code only.
- **Transaction Status over HTTP** is implemented (OAuth token, request body,
  result address with the question id) but is **idle until a `CredentialSealer`
  exists**: Safaricom wants the initiator password encrypted with its public
  certificate, which needs the certificate, the initiator's stored login (not
  collected yet) and a crypto dependency. Until then `is_wired()` is false, the
  worker asks nothing, and receipts wait for a person with `payments.verify`.
- **Staff screen:** `/mpesa` in the app (receipts, filters, verification
  evidence, conflicts, reconciliation, manual assignment, history).

This document writes no migration, route or code. The SQL below is the exact
proposed `0037_mpesa_receipts.sql` after the owner's amendments. Sandbox only:
production activation, live Safaricom calls and router changes are not
authorized. **Daraja wire contracts are not yet verified against Safaricom's
official documentation** (see "Contract verification status"); the migration
must not be written until that is done.
Builds on `docs/phase-6c-mpesa-design.md` and the merged settings slice.

## Contract verification status (blocking)

The owner required the Daraja contracts to be checked against official
documentation before the migration is written. Status when this was written:

- Safaricom's developer portal (`developer.safaricom.co.ke`) pages for the C2B
  Register URL and Transaction Status APIs exist, but they load their content
  with scripts, and what could be retrieved from them was only a title and an
  overview. The request and callback field lists, the MSISDN handling, the
  merchant response codes and any statement about callback source addresses
  were **not** available from them. The field lists in this document come from
  public third-party integration guides and are therefore **unverified**.
- Official statements that could be read: the portal's Getting Started page says
  security credentials are the initiator password encrypted with M-Pesa's public
  key certificate, with a different certificate for sandbox and production.
- **No source address list is recorded here, and none may be guessed.**

Needed from the owner (who has portal access) before 0037 is written: the text
of the C2B Register URL page, the C2B confirmation payload and response
definitions, the Transaction Status request, synchronous response and result
callback definitions, and Safaricom's own confirmation of the callback source
addresses for production. Alternatively Safaricom support can confirm them in
writing. Until then the parts that depend on exact wire format (the callback
parser and the Transaction Status client) stay isolated and marked unverified.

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
| GET | `/mpesa/receipts?state=&search=&limit=&offset=` | Queue and history, newest first (created time, then id). Returns `{items, total, limit, offset}`. Filter and search run on the server before paging; limit 1 to 100 (default 50); search matches receipt number, account typed, shortcode or amount |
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

## Owner decisions and mandatory safeguards (approved 2026-12-10)

| ID | Decision | Binding requirement |
|---|---|---|
| D1 | Transaction Status API verifies every automatically allocated receipt | No credit on the callback alone. The status result must independently establish: transaction reference, success status, amount, receiving shortcode, and the correct ISP and environment. If any of the five cannot be established, the receipt is held for reconciliation. The database rejects a `transaction_status` verification unless the stored status fields equal the receipt's. |
| D2 | Sandbox is dry-run only | No wallet credit, journal entry, subscription activation or router change, enforced in the database and in the application. |
| D3 | Till receipts are matched manually | No automatic matching by phone number alone, in this slice or later, unless the owner reverses this. |
| D4 | Staff verification with stricter controls | New permission `payments.verify`, separate from `payments.record`; the verifier cannot be the person who recorded the credentials or the person assigning the receipt; supporting evidence is mandatory (for example an independently obtained M-Pesa statement). A staff assertion alone is never enough. |
| D5 | Alerts by audit plus SMS to the owner | For persistent failures, conflicting receipts and exhausted retries; rate-limited and deduplicated (one SMS per kind and reference per hour). |
| D6 | Safaricom address allow-list is mandatory in production | Taken only from Safaricom's authoritative documentation or written confirmation. Production refuses to start with M-Pesa enabled and the list empty. No guessed ranges. |

Additional safeguards, all binding:

- **Callbacks:** tokens and credentials are never logged; forwarded client
  address headers are trusted only from explicitly trusted proxies; tokens can
  be rotated and revoked; strict parsing, a request-size limit and rate limiting
  apply; an accepted response is sent only after the receipt is durably
  committed or an identical receipt already exists.
- **Conflicts:** a second callback for the same `TransID` that differs in
  amount, shortcode or reference never overwrites. It is stored in a quarantine
  table (`isp.mpesa_receipt_conflicts`) and alerts the owner; the first receipt
  stands until staff resolve the conflict.
- **Money and history:** amounts are exact integers in minor units (`bigint`,
  never floating point); the original receipt data is preserved and immutable;
  nothing in this slice has a delete grant; allocation is idempotent in the
  database (unique payment link, unique payment idempotency key); workers take
  receipts with `FOR UPDATE SKIP LOCKED` so two workers cannot allocate one
  receipt; sandbox isolation is enforced by database constraints and checked
  again in the application; credentials stay encrypted and per ISP.

### Schema amendments to the proposal below

Add to `mpesa_receipts`: `verified_via` (`transaction_status` or `staff`),
`evidence_ref` (mandatory for staff verification), and the stored status result
(`ts_receipt_no`, `ts_amount_minor`, `ts_shortcode`, `ts_success`,
`ts_checked_at`). Constraints: a staff verification needs `verified_by`,
`evidence_ref` and a reason, and the verifier must differ from `assigned_by`;
a `transaction_status` verification needs `ts_success` and all three stored
values equal to the receipt's. Add `isp.mpesa_receipt_conflicts` (quarantine:
tenant, environment, trans_id, the differing fields, payload hash, state
`open` or `resolved`, resolved_by, reason) and `isp.mpesa_alerts` (tenant, kind,
reference, first and last seen, count, last notified) for deduplicated alerts.
Add the `payments.verify` permission to the permission list and to the owner
role only by default.

## Decision record from the earlier proposal (superseded by the table above)

The earlier options D1 to D6 are answered above. Recommended choices were
adopted with the stricter controls shown.

## Sandbox finding: the validation address

Registering only the confirmation address was refused by the Safaricom sandbox (status 400, with the
C2B test shortcode). Registration now also sends a validation address,
`.../{token}/validation`. It follows the same secret and source rules as the confirmation address,
stores nothing, and always answers "accepted". `ResponseType` stays `Completed`, so a payment is never
held back waiting for it, and only the confirmation address ever stores a receipt.
