# Incident runbook

Status: what to do, who decides, what to write down. Not legal advice.
Timelines under the Kenya Data Protection Act are marked **confirm with a lawyer**.
No phone numbers, keys, or customer text in this file or in chat logs you paste.

Write every incident in one place the owner can read: time, who noticed, what you did, what you did not do.

## Site down

Who decides: the owner, with the technician.

1. Confirm it is the site, not one phone. Check the router page for an open unreachable incident.
2. If every router is unreachable and pause-when-offline is on, new purchases are already stopped. Vouchers still redeem. Say that to anyone asking.
3. One text goes to the escalation number when the incident opens, and one when it recovers, if SMS is on. Do not campaign "we are down" to every customer unless the owner asks.
4. Restore the link or the power. Do not change RADIUS or paste new router config during the outage unless the owner says so.
5. When it recovers, confirm one test login, then note the start and end time.

## Payments not matching

Who decides: finance, then the owner if money moved.

1. A callback stores a claim. Credit happens only after the status check matches amount and shortcode. Do not mark an order paid by hand.
2. Write down the receipt reference and the amount. Do not paste the raw callback.
3. If the order expired before success, the order stays expired. Money is not lost; it is held or credited forward. Check in the code for the exact rule before you tell a customer.
4. Production stays as it was. Do not "fix" a mismatch by widening the IP allow-list or turning mock pay on.
5. Unmatched claims after a database restore are normal. Re-check them. See `docs/operations.md`.

## Suspected leaked password or key

Who decides: the owner. Platform staff if it is a platform login or the server.

1. Do not reset by sharing a new password in chat. The person signs in and changes it, or you revoke the session and they use the invitation or recovery path. Check in the code which recovery exists. Administrator-set passwords are not supported.
2. If a staff account: revoke sessions, require two-step again, audit who signed in.
3. If the master key (`ISP_MASTER_KEYS`) or a provider API key: treat stored secrets as exposed. Rotate. The key ring holds numbered versions (`ISP_MASTER_KEYS`, `ISP_ACTIVE_MASTER_KEY`), but a documented rotation procedure has not been checked: ask before you change the key. The key is not in the database.
4. If `RADIUS_AUTH_TOKEN` or a router shared secret: rotate, update FreeRADIUS, update the router. Old sessions keep running until they re-check.
5. Write down what leaked, when you noticed, and what you rotated. Do not put the secret in the note.

## Suspected data breach

Who decides: the owner. No one else notifies a regulator.

1. Stop the bleeding. Revoke the session or the key. Do not wipe the database. You need the log.
2. Record: what data (customers, phones, payments, passes), how many people, when it started, when you noticed, whether it is still open.
3. Do not email a spreadsheet of the affected people to "check".
4. Tell the people whose data it was, in plain language, once the owner has the facts. What was taken, what you are doing, what they should do.
5. Kenya Data Protection Act: the Office of the Data Protection Commissioner expects a notification within a set time of becoming aware. **Confirm with a lawyer** the exact trigger, the clock (often discussed as 72 hours), and whether this incident meets the bar. Do not guess the form or the deadline from this file.
6. Keep the note, the lawyer's advice, and the decision. That is the record.

## After any incident

- One short note: start, end, impact, what you changed.
- If you changed a secret, confirm the new one works with a test that does not print it.
- Do not deploy a code fix in the same hour unless the owner asks. Write the symptom first.

## Check in the code

- Session revoke for a staff user: no dedicated route was found. Removing the member is the route that exists (`tenant.rs`; the last active owner cannot be removed). Confirm that it ends open sessions before relying on it.
- Invitations can be revoked: `POST /invitations/{id}/revoke` (staff) and the platform equivalent.
- Exact unpaid-but-successful M-Pesa behaviour (hold vs credit forward).
