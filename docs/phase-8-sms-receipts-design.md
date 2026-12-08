# Phase 8: SMS receipts and notices (design only)

Status: proposal for owner review. No code or migration. Builds on `docs/sms.md` (sender program contract, daily cost cap, masked logging). Next free migration: 0025.

## 1. What gets sent

| Notice | Trigger | Example text (<= 160 chars, printable ASCII) |
| --- | --- | --- |
| Payment receipt | Payment recorded on a customer | `OxyWiFi: received KES 1,500.00 on 08/12. Ref MPX123. Balance KES 0.00. Thank you.` |
| Hotspot pass | Mock/real payment confirmed or voucher redeemed | `OxyWiFi: your 1 hour pass is recorded. Ref 7F3A9C. Help 0700 000 000.` |
| Invoice issued | Invoice created (lead time already configurable) | `OxyWiFi: invoice INV-0042 KES 1,740.00 due 14/12.` |
| Expiry reminder | N days before a PPPoE period ends (default 3) | `OxyWiFi: your plan ends 12/12. Pay KES 1,740.00 to stay online.` |

Start with the first two (the customer already acted and expects confirmation). Invoice and reminder notices follow once the first two are proven.

## 2. Rules

- **Off by default, per ISP.** Platform `SMS_ENABLED` must be on and the ISP must switch notices on, each notice type separately.
- **Consent.** A receipt goes only to the number the customer gave us for that service (customer phone, or the phone typed at the portal). No marketing, no other recipients. Customers can be marked "no SMS".
- **Content.** Fixed templates, filled only with: ISP display name, amount, date, plan name, reference, balance, care phone. No names of other people, no tokens, no passwords, no voucher codes, no router details. Templates are code, not free text from staff, so an attacker with staff access cannot send arbitrary messages to customers.
- **Cost control.** Existing platform daily cap stays. Add a per-ISP daily cap (default 200) and a monthly count shown to the ISP. Open question: does the ISP pay per message through its own provider account, or does the platform resell? Recommended: each ISP uses the platform sender at cost, shown as a monthly count, billed outside this system for now.
- **Never block the money path.** Notices are written to an outbox row inside the same transaction as the payment (so a receipt is never lost or duplicated), and a separate worker sends them. A failed or slow SMS provider never fails a payment or redemption.
- **Idempotent.** One notice per (ISP, event id, notice type), enforced by a unique key. Retries: 3 attempts, backoff 1, 5, 30 minutes, then `failed` (visible, not retried forever).
- **Privacy.** Phone numbers are masked in logs and audit; the message text is stored (needed for support disputes) for 90 days, then dropped, keeping only status and time.

## 3. Data (migration 0025 outline)

`isp.sms_settings` (tenant, enabled, per-type switches, daily cap, sender id), `isp.sms_notices` (tenant, id, kind, event ref, phone, text, state `queued|sent|failed|skipped`, attempts, next_attempt_at, sent_at; unique tenant+kind+event ref), forced RLS like other tables; only the system worker updates state. A customer flag `sms_opt_out`.

## 4. Delivery slices

1. Settings, outbox table, template rendering with unit tests (length, ASCII, no unexpected fields), worker with the existing sender, payment receipt and pass notices, per-ISP cap, tests (idempotence, provider failure does not fail payment, tenant isolation, opt-out, caps).
2. Staff screen: switches, today/month counts, failed list with resend (rate limited).
3. Invoice and expiry reminders using the existing billing clock.

## 5. Decisions needed

1. Cost model: ISPs use the platform sender and pay per message later (recommended), or each ISP brings its own provider account?
2. Start with payment receipt and hotspot pass notices only (recommended)?
3. Retention of message text: 90 days (recommended)?
4. Default per-ISP daily cap 200?
5. Customer consent: opt-out flag only (recommended), or explicit opt-in at registration?
