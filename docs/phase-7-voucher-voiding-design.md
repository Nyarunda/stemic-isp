# Phase 7: Voucher voiding (design only, for review)

Status: **design only. Nothing in this document is implemented.** No migration, no route, no screen. Financial voiding is not built until the owner has reviewed and approved the accounting below.

Migration numbers: 0033 is reserved for ChatGPT's PR #89. If implementation is later approved it needs 0034 or later, agreed with ChatGPT before the PR opens.

Builds on `phase-7-agent-vouchers-design.md` (float, batches, redemption, expiry and breakage). Vocabulary: **face** is what the agent pays per voucher (net plus tax); **commission** is credited to the agent's float at each redemption, not at issue.

## 1. Purpose and scope

An ISP sometimes needs to cancel vouchers that are still unused: a batch issued to the wrong agent or plan, a printing fault, a batch lost or stolen, a dispute, or an agent leaving. Voiding takes unused vouchers out of circulation and returns what the agent paid for them to the agent's float.

In scope: voiding a whole batch, voiding part of a batch (by count or by chosen vouchers), the refund to float, journal entries, the effect on deferred revenue and the billing report, concurrency with redemption and expiry, permissions, MFA, approvals, idempotency, audit and reconciliation.

Out of scope: voiding a redeemed voucher (that is a refund of a hotspot pass, which already exists as a prorated wallet credit and is a different flow), cash payout of float to an agent, changing a batch after issue, real M-Pesa.

## 2. Rules that cannot be broken

1. Only a voucher in state `issued` whose batch has not passed `expires_at` can be voided. A `redeemed`, `expired` or already `voided` voucher is never voidable.
2. A void refunds exactly face value per voucher voided, the amount that was credited to 2400 when the batch was issued. No commission is involved because none was paid at issue.
3. Every void is one atomic transaction: voucher states, journal entry, float entry and audit record all commit or none do.
4. Voided is terminal. A voided voucher cannot be redeemed, restored or re-issued; a new batch is issued instead.
5. Nothing is edited in place. Journal, float entries and void records are append only; corrections are new entries that reverse.
6. A voided code behaves exactly like any unknown code to the public (same response, same timing), so it is not an oracle.

## 3. Accounting

Voiding reverses the issue entry for the vouchers voided only.

| Event | Debit | Credit | Amount |
| --- | --- | --- | --- |
| Batch issued (existing) | 2300 Agent float | 2400 Deferred voucher revenue | face × quantity |
| **Void of n vouchers** | 2400 Deferred voucher revenue | 2300 Agent float | face × n |
| Redemption (existing) | 2400 face; 5200 commission | 4100 net; 2200 tax; 2300 commission | per voucher |
| Expiry (existing) | 2400 | 4950 Breakage | face × expired |

Worked example. Face 10,000, batch of 10, commission 10%. Issue: Dr 2300 100,000 / Cr 2400 100,000. Three redeemed: Dr 2400 30,000, Cr 4100 and 2200 30,000; Dr 5200 3,000 / Cr 2300 3,000. The ISP then voids 4 unused vouchers: Dr 2400 40,000 / Cr 2300 40,000. The remaining 3 later expire: Dr 2400 30,000 / Cr 4950 30,000. Deferred revenue ends at 0; the batch has recognised 30,000 of revenue (net of tax in 4100/2200), 30,000 breakage, and returned 40,000 to the agent.

Effects:

- **Revenue.** A void recognises no revenue and no tax; it only moves a liability from deferred revenue back to the agent. It never touches 4100, 2200, 4950 or 5200.
- **Deferred revenue** falls by face × n; it must equal the face of vouchers still `issued` at all times (the check the billing report already makes).
- **Breakage.** Voided vouchers are excluded from expiry. Expiry becomes "every still-issued voucher of the batch", and the expiry entry amount is face × count of vouchers actually moved to `expired`, not face × quantity. (This is a change to the existing expiry job to be made together with voiding.)
- **Commission.** Unaffected: none was paid on unredeemed vouchers.
- **Tax.** None, because no service was supplied; consistent with tax at redemption.
- **Idempotency key of the entry:** `voucher-void:<void_id>`, one entry per void request.

Partial void: allowed by selecting voucher ids (a typed or scanned code list, up to 500) or by count (the oldest unused first). The unit is the voucher; the entry is face × number actually voided.

### Float must stay non-negative

Refunding to float only increases the balance, so a void can never make float negative. Voiding is **not** a cash payout; paying float back out as money is a separate future feature with its own approval.

## 4. Data model (proposed, migration 0034 or later, not written)

- `voucher_voids`: `id`, `tenant_id`, `batch_id`, `agent_id`, `kind` (`full` or `partial`), `voucher_count`, `face_minor`, `refund_minor` (= count × face, checked), `reason_code` (enum: `wrong_agent`, `wrong_plan`, `lost_or_stolen`, `printing_fault`, `dispute`, `agent_ended`, `other`), `reason_note` (≤ 200 chars, required for `other`), `state` (`requested`, `executed`, `rejected`, `cancelled`; approval and execution are one step), `requested_by`, `approved_by`, `executed_at`, `idempotency_key`, `journal_entry_id`, `float_entry_id`, `created_at`. Append-only except the guarded state transition.
- `voucher_void_items`: `void_id`, `voucher_id` unique across all voids, so a voucher can belong to at most one void; a unique constraint is the backstop against double voiding.
- `vouchers.state` already allows `voided`; the guard function is extended to allow `issued → voided` only inside the void function, and only when the batch is unexpired.
- `agent_float_entries.kind` gains `void_refund` (positive amount).
- New permission `vouchers.void` and (for approval) `vouchers.void_approve`, seeded to owner and finance; admin may request only. Support and viewer have neither.
- All writes through a `SECURITY DEFINER` function owned by `isp_migrator`, as for batches and redemption, so the application role cannot update voucher state directly.

## 5. Concurrency: void against redeem and expire

The race to avoid: a customer redeems a voucher at the moment staff void it, giving either a free pass plus a refund (money out twice) or a refunded voucher that still works.

Design:

1. The void function locks the batch row (`FOR UPDATE`) and then each target voucher row (`FOR UPDATE`, ordered by id to avoid deadlocks) before reading state. Redemption already takes the voucher row lock and rechecks `state = 'issued'`; the expiry job does the same per batch.
2. Whichever transaction gets the row lock first wins. The other re-reads the state after the lock: redemption sees `voided` and refuses (same generic "invalid code" answer); void sees `redeemed` and skips or fails.
3. **Partial void under contention:** a full-batch void that finds some vouchers already redeemed does not fail; it voids the still-issued ones and records how many were skipped and why. A void by explicit voucher list fails the whole request if any listed voucher is no longer `issued`, so staff never refund a voucher they believe is unused when it is not. The choice between "skip" and "fail" is stated on the request (`on_conflict = skip | fail`, default `fail` for lists, `skip` for a full-batch void).
4. The refund amount is computed from the vouchers actually voided inside the same transaction, never from the request.
5. A void against a batch past `expires_at` is refused; expiry owns that state, and the clock is checked inside the transaction, as the redemption guard does.
6. Tests required with the implementation: simultaneous redeem and void of one voucher (exactly one wins, money consistent either way), simultaneous void and expiry, two concurrent voids of overlapping sets (no voucher voided twice, refund once).

## 6. Idempotency

The request carries an `idempotency_key`, unique per ISP (same rule as batches: 8–64 characters). A repeat with the same key and the same body returns the original result with no second effect; the same key with a different body is a conflict. The journal entry key `voucher-void:<void_id>` and the unique `voucher_void_items.voucher_id` stop a double void even if the application layer is bypassed.

## 7. Who can do it: permissions, MFA, approval

| Step | Who | Needs |
| --- | --- | --- |
| Request a void | owner, admin, finance | `vouchers.void`, MFA verified in this session |
| Approve and execute | owner, finance | `vouchers.void_approve`, MFA verified in this session, and not the same person as the requester (except a sole-owner ISP, recorded as self-approved) |
| View voids | owner, admin, finance, support | `vouchers.read` |

- **MFA.** Both request and approval require an MFA-verified session using the same check as router credential reveal (`mfa_enabled` and `mfa_verified`), with the same error answers (MFA setup required, MFA required).
- **Four-eyes approval.** A void moves money, so a second person approves, always; there is no value threshold for auto-approval.
- The requester cannot approve their own request, even as owner, unless the ISP has a single staff member (the sole owner may approve with MFA; recorded as self-approved).
- A pending request holds no lock on vouchers. The vouchers can still be redeemed until approval executes; approval re-checks everything inside the transaction (section 5). A request that finds nothing voidable is rejected with the reason.
- Requests do not lapse by time (owner decision); they stay pending until approved, rejected or cancelled.

## 8. Audit

Every step writes an audit record (no codes, no hashes, no secrets): `vouchers.void.requested`, `approved`, `rejected`, `cancelled`, `executed`, plus `executed` details: batch, agent, counts requested, voided and skipped, refund amount, journal entry id, reason code. The audit history screen for a batch lists its voids with who and when. The reason note is staff text, shown only to staff, kept with the void record.

## 9. Reconciliation and reporting

- **Journal vs vouchers (extends the billing-report checks from PR #90).** Sales (2400 credits from `voucher-batch:`) minus voids (2400 debits from `voucher-void:`) minus redemptions minus expiry equals deferred revenue now, and deferred revenue now equals the face of vouchers in state `issued`. A new line "Voided and refunded to agents" is added to the voucher card; `recognised_minor` is unchanged (voids are not revenue).
- **Float vs journal.** For each agent, float entries sum (`topup + batch + commission + void_refund`) must equal the agent's share of 2300; the agent reconciliation slice is built after this design is approved.
- **Void integrity.** Per executed void: `refund_minor = count × face`, count equals void items, items are all `voided`, one journal entry and one float entry exist. A scheduled check flags any void that fails these.
- A void's journal date is the execution date in the ISP's time zone; the report windows by journal date like the other lines.

## 10. Failure modes and handling

| Case | Result |
| --- | --- |
| Voucher redeemed before void commits | Skipped or whole request fails (section 5); nothing refunded for it |
| Same request sent twice | Original result returned; no second refund |
| Batch already expired | Refused |
| Approval by requester | Refused |
| MFA missing or stale | Refused with the MFA error |
| Server dies mid-transaction | Nothing committed; request stays `approved` and can be retried safely with the same key |
| Another ISP's batch id | Not found (forced RLS) |

## 11. Screens (later)

Agent page, batch row: "Void…" opens a form (all unused, or enter a count, or paste codes; reason; note). A summary shows how many are voidable now and the refund. A pending request appears under "Voids awaiting approval" for approvers. The batch row shows voided count beside issued, redeemed, expired.

## 12. Delivery plan if approved (each a separate PR, all CI green, explicit owner approval before merge)

1. Migration 0034+ (tables, permissions, guard, function) and the void execution with tests for accounting, concurrency, idempotency and permissions. Includes the expiry-job amount change.
2. Request and approval API and the staff screen with MFA, audit and browser tests.
3. Billing-report "voided" line and reconciliation checks.
4. Agent reconciliation statement (after financial reconciliation).

## 13. Owner decisions (recorded 2026-12-08)

1. **Approval:** every void needs a second approver (owner or finance, never the requester). No auto-approval threshold.
2. **Sole-owner ISPs:** the owner may approve their own void with MFA; it is recorded as self-approved.
3. **Reason codes:** as listed in section 4; a note is required only for `other`.
4. **Full-batch void with redeemed vouchers:** skip the redeemed ones and void the rest, recording how many were skipped. A void by pasted code list still fails entirely if any listed code is no longer unused.
5. **Request expiry:** an unapproved request does not lapse. It stays pending until approved, rejected or cancelled by the requester. Approval still re-checks everything at execution time, so a stale request that finds nothing voidable is rejected with the reason.
6. **Refund destination:** always the agent's float, never cash.
7. **Expiry job:** breakage is valued by vouchers actually expired, not face times the batch quantity.

Status: design approved on these points. Implementation (migration 0034 or later, coordinated with ChatGPT) starts only when the owner says so.
