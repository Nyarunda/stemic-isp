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
- **Provider: each ISP brings its own account (owner decision, 8 Dec 2026).** The platform never pays for or resells SMS. An ISP owner enters their provider credentials (Africa's Talking first: username and API key) and an optional sender name. They are stored like router passwords: encrypted, write-only, MFA-gated to set or replace, no read-back endpoint, never logged or audited, never sent to the browser. Support recovers by replacing them and pressing "send test message".
- **Sender contract extension.** The platform sender program (`SMS_SENDER_COMMAND`) still runs with an empty environment. For an ISP's own account the API adds `--stdin-credentials`: standard input then carries `AT_USERNAME=...` and `AT_API_KEY=...` lines, a blank line, then the message. Credentials never appear in arguments, environment or logs. The existing platform account stays for phone-number verification codes only.
- **Cost control.** Platform daily cap stays as a safety limit. Per-ISP daily cap default 200 (adjustable by the ISP, maximum 5,000), and a monthly count shown to the ISP. Since the ISP pays its own provider, the cap protects them from a loop, not the platform.
- **Never block the money path.** Notices are written to an outbox row inside the same transaction as the payment (so a receipt is never lost or duplicated), and a separate worker sends them. A failed or slow SMS provider never fails a payment or redemption.
- **Idempotent.** One notice per (ISP, event id, notice type), enforced by a unique key. Retries: 3 attempts, backoff 1, 5, 30 minutes, then `failed` (visible, not retried forever).
- **Privacy.** Phone numbers are masked in logs and audit; the message text is stored (needed for support disputes) for 90 days, then dropped, keeping only status and time.

## 3. Data (migration 0025 outline)

`isp.sms_settings` (tenant, enabled, per-type switches, daily cap, sender id; provider credentials live in the encrypted secrets store under `sms.provider`, never in this table), `isp.sms_notices` (tenant, id, kind, event ref, phone, text, state `queued|sent|failed|skipped`, attempts, next_attempt_at, sent_at; unique tenant+kind+event ref), forced RLS like other tables; only the system worker updates state. A customer flag `sms_opt_out`.

## 4. Delivery slices

1. Settings, outbox table, template rendering with unit tests (length, ASCII, no unexpected fields), worker with the existing sender, payment receipt and pass notices, per-ISP cap, tests (idempotence, provider failure does not fail payment, tenant isolation, opt-out, caps).
2. Staff screen: switches, today/month counts, failed list with resend (rate limited).
3. Invoice and expiry reminders using the existing billing clock.

## 5. Decisions (owner, 8 Dec 2026)

1. Cost model: each ISP brings its own provider account. Decided.
2. First slice: payment receipt and hotspot pass notices only. Decided.
3. Message text kept 90 days. Decided.
4. Default per-ISP daily cap 200. Decided (adjustable per ISP).
5. Consent: opt-out flag only. Decided.


## Slice 3: reminders (migration 0030)

Three categories, each off until the ISP turns it on, each with its own lead time:
invoice due soon (1 to 14 days before the due date), invoice overdue (1 to 30 days
after) and PPPoE plan about to end (1 to 14 days before the end of the latest paid
period). Reversed settlements do not count as paid or as service.

- **Scan:** every 15 minutes the worker lists ISPs with a category on and queues
  reminders. The event reference is `inv:<invoice>:due`, `inv:<invoice>:overdue` or
  `sub:<subscription>:<period end>`, so the existing unique (tenant, kind, event_ref)
  makes a repeated scan, or two instances, queue each reminder once. A renewal moves the
  period end, so the next expiry gets its own reminder. A number gets at most one
  reminder in 20 hours. Only Kenyan mobile numbers of customers that are not closed.
  Overdue reminders stop after 60 days.
- **Sending re-checks:** at send time the sender checks again that the category is on,
  the invoice is still unpaid and not voided (or the plan not renewed), the customer is
  not closed and the number has not opted out (this applies to every kind now). If not,
  the notice is marked "not sent" with the reason, not failed.
- **Hours and limits:** reminders wait out 20:00 to 08:00 Nairobi time and stay under 80%
  of the ISP's daily limit, so receipts and pass notices keep the rest. Waiting does not
  use a try. A reminder older than two days is dropped.
- **Visibility:** the staff Messages list filters by the three new types and shows the
  reason codes; the Reminders card sets switches and days.
- **Not done:** per-attempt history, templates per ISP, and reminders for hotspot passes.
