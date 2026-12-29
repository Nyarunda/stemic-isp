# Read-only review: money paths

Status: independent review. Findings only. Nothing was changed.
Reviewer should check each file and line against the repository before treating a finding as fact.
Source: main at the branch point of `docs-independent-review`.

Paths covered: M-Pesa callbacks, voucher redeem and voids, the journal, the agent float, RADIUS authorize.

## Summary

The money paths are built to fail closed and to book once. Callbacks are claims, not credits. Voucher codes are hashed and shown once. The journal is balanced, immutable, and idempotent. RADIUS authorize does not write to a router.

No critical defect was found in the files read. The items below are gaps, residual risks, or things to confirm.

## Findings

### Medium

**M1. STK result contract is marked unverified, and production STK callbacks are refused.**
File: `backend/api/src/routes/mpesa_callbacks.rs`, `stk_result`.
The handler comment says the STK callback contract is unverified. A non-sandbox environment is rejected with Forbidden. A success is only a receipt claim.
Impact: production STK cannot complete through this route until the contract is confirmed and the sandbox-only guard is deliberately lifted.
Do not fix in this review.

**M2. A stored confirmation still credits nothing until a later verification step.**
File: `backend/api/src/routes/mpesa_callbacks.rs`, `confirmation`, and `backend/api/src/mpesa_receipts.rs` (ingest).
This is correct. The risk is operational: if the status-query / match step is slow or off, money sits as a claim. Confirm the matcher is on for the pilot and that unmatched receipts are visible to staff.

### Low

**L1. Production IP allow-list allows a /16.**
File: `backend/api/src/routes/mpesa_callbacks.rs`, `acceptable_entry`.
IPv4 prefix must be at least /16, IPv6 at least /48. A /16 is 65,536 addresses. Combined with the unguessable token this is acceptable, but a narrower list is safer. Empty list correctly refuses production.

**L2. Callback acknowledgement is returned for duplicate and conflict.**
File: `backend/api/src/routes/mpesa_callbacks.rs`, `confirmation`.
By design, so Safaricom does not retry forever. Confirm the first copy is the one that stands and a conflicting body cannot overwrite it (`Ingested::Conflict`).

**L3. Journal idempotency fallback compares lines when no fingerprint is stored.**
File: `backend/api/src/journal.rs`, `post`.
New rows store a SHA-256 fingerprint. Old rows fall back to currency, memo, reverses, and line-by-line compare. That is sound. Confirm no production row lacks a fingerprint if you rely on the fast path only.

**L4. Agent float is a sum of entries, not a single balance column.**
File: `backend/api/src/routes/vouchers.rs`, `AGENT_SQL` and `create_batch`.
Balance is `sum(amount_minor)` under a row lock on the agent. Correct if every movement inserts a float entry in the same transaction as the journal. Confirm void and expiry do that (void header in `voucher_voids.rs` says Dr 2400 / Cr 2300).

**L5. RADIUS authorize does not push state to the router.**
File: `backend/api/src/radius.rs` (`decide` / authorize path).
Limits are in the Access-Accept. A running session keeps them until Session-Timeout or reconnect. Not a defect. Do not treat Disconnect (worker off) as proven on hardware.

### Info

**I1. Voucher import was correctly skipped.**
Redeem, expiry, and void all book the voucher liability. Recording old codes with no opening balance would book revenue twice and can drive that account negative. Leaving old codes on the old system is the right call unless an accountant posts an opening balance.

**I2. `docs/mpesa-readiness-audit.md` is stale.**
It says real M-Pesa is not built. Callbacks, receipts, and STK request tables now exist. Do not use that audit as the current gap list.

**I3. Self-approval of a void is limited to a sole owner.**
File: `backend/api/src/routes/voucher_voids.rs`, `approve_void`.
Requires MFA, `role_key == owner`, and exactly one active membership. Sound for a one-person ISP. Confirm the count cannot be raced by a second invite committing between the check and the post.

## What looked solid

- Callback token: 32 random bytes, constant-time compare, unknown and wrong token both 404 (`environment_for`, `admit`).
- Production callbacks refused when the allow-list is empty.
- Journal: balanced lines, idempotency key unique per tenant, fingerprint mismatch is 409, `reversal:` namespace reserved, a reversal cannot be reversed (`journal.rs`).
- Voucher codes: HMAC-SHA256 with tenant id, shown once, not stored (`vouchers.rs` module docs and `hash_code`).
- Batch issue locks the agent and refuses when float < face × quantity.
- Void locks agent then vouchers, so a redeem either wins or finds the voucher voided.
- RADIUS path does not contact the router.

## Not reviewed line by line

- `mpesa_receipts::ingest` body (only the callback call site).
- Expiry job that books breakage.
- Portal `mock_pay` production guard. Checked afterwards: `config.rs` (`mock_payments_allowed`) refuses to start with `PORTAL_MOCK_PAYMENTS=true` unless cookies are non-secure AND the server binds to loopback, and `mock_pay` also checks the flag. So it cannot be on in a normal production setup.
- RADIUS `decide_service` FUP arithmetic.
