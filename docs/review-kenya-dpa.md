# Kenya Data Protection Act notes (pilot)

Status: notes for the owner. Not legal advice. The erasure decision is open and is yours.
No code was changed.

## Registration

The Data Protection Act, 2019 requires a data controller or processor who meets the ODPC thresholds to register. For a pilot ISP this usually means:

- Confirm whether OxyWiFi (or Stemic, if Stemic is the processor) must register with the Office of the Data Protection Commissioner.
- If yes, keep the certificate outside git and note the expiry.
- Name the controller (the ISP) and the processor (the platform operator), and have a short written arrangement.

This note does not decide that. Check the current ODPC guidance before go-live.

## What the pilot stores about a customer

| Data | Where | Needed for |
|------|--------|------------|
| Name, phone | `customers` | Account, SMS, receipts |
| Email | optional | Notices |
| M-Pesa receipt fields (amount, receipt number, masked phone) | `mpesa_receipts` | Matching money |
| Hotspot phone on an order | portal orders | The pass |
| RADIUS user name, session counters, NAS id | `radius_sessions`, `hotspot_sessions` | Access and FUP |
| Voucher: hash of the code, last 4 characters | `vouchers` | Redeem without storing the code |
| Device: a keyed one-way code of the device address, never the address (checked in `routes/radius.rs` `device_key`) | `hotspot_sessions`, `hotspot_access_grants`, `blocked_devices` | Device limit and blocking |
| Audit: actor, action, ip, no secrets | `audit` | Accountability |

Staff data (email, password hash, MFA secret) is separate and more sensitive. MFA secrets are encrypted and not readable by the app role.

## Retention

Suggested, for you to accept or change:

| Data | Proposed keep | Why |
|------|----------------|-----|
| Journal and receipts | 7 years | Tax / books |
| Audit log | 2 years, then archive | Security |
| RADIUS session rows | 12 months | FUP disputes |
| Unredeemed voucher hashes | Until expiry + 90 days | Voids and disputes |
| SMS bodies | Short; existing job clears old bodies | `sms_notices` already blanks old bodies |

None of these periods are enforced in code by this note.

## Erasure (open decision)

A customer may ask for erasure. Money records usually cannot be deleted. A workable split:

- Keep the journal, receipt numbers, and amounts (legal obligation).
- Remove or irreversibly mask name, phone, and email on the customer row after the account is closed and any dispute window has passed.
- Keep voucher hashes (they are not the code) until the retention above, then delete.
- Do not promise full deletion of financial records.

**Decision needed from you:** after how many days a closed customer may be masked automatically, and whether hotspot-only buyers (no account) are in scope.

What already exists (checked in the code): `POST /customers/{id}/erase`, a staff action on a **closed** customer. It replaces the name, clears phone, email, site and notes, and sets `erased_at`; the account number and financial links stay. It cannot be undone and is not automatic. What it does **not** reach: phone numbers in hotspot orders and passes, SMS notice rows (bodies are blanked after 90 days, the phone stays), RADIUS and hotspot session rows, and the receipt tables. Those need a decision before anyone is told that all personal data is erased.

## Pilot hygiene

- No customer data in git, logs, or audit details (already the rule; keep it).
- Backups are personal data. `docs/operations.md` already says dumps are mode 0600 and must go off-server. Encrypt the off-server copy.
- The lab router must not carry production customer sessions.
