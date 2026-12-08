# Phase 7: Agent voucher codes (design only)

Status: proposal for owner review. No code, migration or network change is part of this document. Next free migration is 0023.

## 1. What agents are and how money moves

An **agent** is a reseller (shop, kiosk, person) who buys hotspot vouchers from an ISP and sells them on. Two supply models, chosen per agent:

| Model | Agent pays | Risk held by |
| --- | --- | --- |
| **Prepaid** (default) | The ISP at issue time, from the agent's float balance, at face value less commission | Agent |
| **Consignment** | Nothing up front; settles on what was *redeemed* in a period | ISP |

Start with prepaid only. Consignment needs credit limits and collections, so it is phase 2 of this feature.

**Commission** is a percentage in basis points (bp) per agent and plan, with an agent default. It is fixed on each voucher at issue, so a later rate change never rewrites history.

## 2. Voucher codes

- 12 characters from a 31-letter alphabet (no 0/O, 1/I/L), grouped `XXXX-XXXX-XXXX`: about 59 bits, drawn from the OS random source. A **batch** can be printed as scratch cards.
- Only a **keyed hash** (HMAC-SHA-256 with a per-ISP key held like the router master keys) is stored, plus the last 4 characters for support. The full code is shown once, at generation, in the download. Same rule as router passwords: no read-back endpoint.
- Lookup is by hash, so a database leak does not yield usable codes.
- Each voucher is bound to one **hotspot plan revision** (price, duration, speed copied at issue).

## 3. Lifecycle

`issued -> sold -> redeemed`, plus terminal `expired`, `voided`.

- **issued**: generated in a batch, held by the agent (or the ISP shelf).
- **sold**: optional agent report ("sold to phone X"), used only for reporting.
- **redeemed**: customer entered it on the portal; pass starts at first confirmed activation, same rule and 24-hour redemption window as paid portal passes (decided earlier). Single use is enforced by one conditional update (`WHERE state = 'issued' ... RETURNING`), so two simultaneous redemptions cannot both win.
- **expired**: unredeemed past the batch expiry (default 12 months, set per batch). Expiry is a state change by a periodic job, plus a check at redemption.
- **voided**: ISP finance voids a batch or single voucher before redemption. Refunds the agent's net cost to their float as a compensating entry, with reason and audit.

A redeemed voucher is never reversed. A wrong redemption is handled as a customer credit adjustment, not by un-redeeming.

## 4. Data model (migration 0023, forced RLS like the rest)

- `agents` (tenant, name, phone, status, commission_default_bp, supply_model, float_account)
- `agent_users` link, so an agent can sign in to a small **agent portal** with role `agent` (see its own batches, float, statements; nothing else). Staff roles unchanged.
- `voucher_batches` (tenant, agent, plan revision, quantity, face_minor, commission_bp, expires_at, created_by, state, idempotency_key)
- `vouchers` (tenant, batch, code_hash UNIQUE per tenant, last4, state, redeemed_at, redeemed_phone_hash, order/pass link)
- `agent_float_entries` append-only (top-up, batch purchase, void refund, adjustment) with running balance computed from entries, never edited
- `voucher_redemption_attempts` (tenant, time, ip bucket, phone hash, result) for fraud controls and history

All writes are `SECURITY DEFINER` functions owned by `isp_migrator`, as for billing, so the app role cannot edit voucher state directly.

## 5. Accounting

Chart additions: `1300 Agent float receivable/prepaid` is not needed under prepaid; use:

| Event | Debit | Credit |
| --- | --- | --- |
| Agent tops up float (cash/M-Pesa/bank) | 1010/1020/1030 | 2300 Agent float (liability) |
| Batch issued to agent | 2300 Agent float | 2400 Deferred voucher revenue (face less commission) |
| Voucher redeemed | 2400 Deferred voucher revenue | 4100 Revenue (net) and 2200 Tax payable |
| Agent commission | 5200 Agent commission expense | 2400 (recognises the discount at redemption) |
| Voucher expires unredeemed | 2400 | 4950 Breakage income (policy: ISP keeps it; owner to confirm) |
| Batch voided | 2400 | 2300 Agent float (see `phase-7-voucher-voiding-design.md`, design only) |

Revenue is recognised **on redemption** (cash-basis rule extended: the agent's cash arrived earlier, but the service is delivered at redemption). Tax follows the ISP's tax mode at redemption. Open question for the owner: recognise tax at issue or redemption (recommended: redemption).

## 6. Fraud prevention

1. **Guess resistance**: 59-bit codes plus attempt limits: 5 failed codes per phone and 20 per IP bucket per 10 minutes, then a 15-minute lockout; uniform "not valid" message for unknown, used, expired and voided (no oracle).
2. **Single use** by conditional update, tested with concurrent redemption.
3. **Velocity alerts**: one phone redeeming more than N vouchers per day; one agent batch redeemed unusually fast; many redemptions from one device bucket.
4. **Batch caps** per agent (quantity and total value per day) and a float check, so a stolen agent login cannot mint unlimited stock. Large batches need a second staff approval above a configurable value.
5. **MFA** required for agent logins and for staff who generate or void batches; every generate, download, void and top-up is audited. Code downloads are logged and available once.
6. **No secrets in logs**: codes are never logged; only last4 and ids.
7. **Void on report**: staff can void unredeemed vouchers of a lost or stolen printed batch; redeemed ones are unaffected.

## 7. Reconciliation

- Daily job and a screen: per agent, float opening + top-ups - batches + voids = closing; vouchers issued = issued + redeemed + expired + voided counts; sum of deferred revenue (2400) equals face-less-commission of unredeemed vouchers. Any mismatch raises a finding and blocks new batches for that agent until reviewed.
- **Statement per agent** (period): batches bought, vouchers redeemed, commission earned (settled by a float credit at each redemption, as built in slice 1; no cash payout code is needed).
- Report additions in billing reports: voucher sales by plan and agent, redemption lag, breakage.

## 8. Screens

Staff: Agents list and detail, create batch (plan, quantity, expiry, agent), download codes (once, CSV/print sheet), void, float top-up, agent statement, redemption history with filters. Portal: "Have a voucher?" field on the hotspot portal. Agent portal: own float, batches, statements. Phone layouts required; covered by the seeded browser tests (`e2e/run.py`) before release.

## 9. Delivery slices (each a separate PR; none touches routers)

1. Migration 0023, definer functions, batch generate, single-use redeem against mock access (no router), journal postings, API tests incl. concurrency and tenant isolation.
2. Staff UI plus portal voucher field; extend e2e.
3. Agent users and portal; float top-ups; statements; reconciliation job and screen.
4. Fraud controls and alerts; settings (caps, approval threshold).
5. Real activation of redeemed vouchers: only through the existing provisioning gates (fencing and verified firewall, owner approval). Until then redemption records an intended grant, as for paid passes.

## 10. Decisions needed from the owner

1. Prepaid-only first (recommended), consignment later?
2. Commission: decided and built as a float credit at each redemption (not monthly).
3. Breakage (unredeemed expired vouchers) recognised as ISP income?
4. Default expiry 12 months; second-approval threshold value?
5. Tax at redemption (recommended)?
6. Printed scratch cards: PDF print sheet now, or CSV only?


## Expiry and breakage (built, migration 0031)

A job runs every ten minutes. For each batch past its expiry with vouchers still `issued`,
it marks them `expired` and posts one journal entry, key `voucher-expiry:<batch>`:
Dr 2400 Deferred voucher revenue, Cr 4950 Voucher breakage income, for the face value of the
vouchers that expired. The ISP keeps the money; no tax is recognised, since no service was
supplied (tax is recognised at redemption). The agent's float is not changed. A voucher can
only expire once and only after its batch expiry (database trigger); redemption was already
refused after expiry. The batch list shows an Expired count; the audit log records
`vouchers.batch_expired`. Owner decision assumed: breakage is ISP income (open question 3).
Not built: voiding, second approval, fraud alerts, and the breakage line in the billing report.
