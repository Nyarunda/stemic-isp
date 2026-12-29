# Data retention schedule (draft)

Status: **draft, awaiting the owner's decision.** Nothing here is policy until the owner says so.
This file does not claim a row is deleted automatically unless that was checked in the code. Where it was not checked, it says so.

Kenya Data Protection Act: keep what you need, no longer, and be able to erase on request. **Confirm with a lawyer** before you adopt the suggested periods.

## What the code does today (checked)

| Data | Automatic? | Source |
|------|------------|--------|
| SMS notice body | Blanked after 90 days. The row remains. | `sms_notices.rs`, `RETENTION_DAYS = 90`. |
| Customer personal fields on erase | Cleared only when staff run erase on a closed customer: name, phone, email, site, notes. `erased_at` stamped. | `customers.rs`. Checked: name, phone, email, site and notes are cleared; closed customers only. It does not reach hotspot orders, passes, SMS rows or sessions. |
| Audit log | Not deleted. UPDATE, DELETE and TRUNCATE are rejected. | README security model. |
| Journal | Not deleted. Reversed, not edited. | README. |

Everything else below is a suggestion. It is not implemented unless a row above says so.

## Suggested schedule

| Kind | Suggested keep | Why | Deleted automatically? |
|------|----------------|-----|------------------------|
| Customers (live) | While the account is open, plus the erase decision | They are the subscriber. | No. Erase is a staff action on a closed customer. Check in the code. |
| Customers (erased) | The erased stub, so the books still balance | Money history must not point at nothing. | Personal fields cleared on erase. Row kept. Check in the code. |
| Hotspot orders | 24 months | Dispute window and M-Pesa reconciliation. | No. Check in the code. |
| Passes / entitlements | 24 months after expiry | Support questions about a code that "used to work". | No. Check in the code. |
| SMS notices (row) | 90 days for the body; row longer if you need the fact it was sent | Body is blanked at 90 days. | Body yes. Row no. |
| SMS opt-outs | While the ISP is a customer of yours | Opt-out must survive a campaign. | No. Check in the code. |
| Sessions (staff) | Idle and absolute expiry already apply | Stolen cookie should die. | Expired sessions: check in the code whether rows are removed. |
| RADIUS / access sessions | 90 days | Usage disputes. | No. Check in the code. |
| M-Pesa receipts / claims | 7 years | Tax and Safaricom disputes. Confirm with a lawyer and the accountant. | No. Check in the code. |
| Journal and invoices | 7 years | Books. | No. Append-only. |
| Audit log | 7 years | Who did what. | No. Append-only. |
| Invitations (accepted or expired) | 90 days after expiry | Token is already hashed. | Check in the code. Expiry is enforced; cleanup is a separate job. |
| Backups | 14 days local, plus the off-server copy you keep | `scripts/backup-database.sh` keeps 14 days locally. | Local dumps past 14 days: check the script. Off-server is your choice. |

## Owner decision needed

1. Accept, shorten, or lengthen each suggested period.
2. Whether erased customers keep a stub (recommended, so receipts still resolve).
3. Whether backups follow the same periods or a shorter one.
4. Who may run erase, and whether it needs a second person.

Do not build deletion jobs from this draft.

## Check in the code

- Exact columns cleared by customer erase.
- Whether expired sessions, old invitations, or old RADIUS rows are deleted by a job.
- Whether hotspot orders or receipts have any retention job.
- Answered: the backup script deletes local dumps older than 14 days (`find ... -mtime +14 -delete`).
